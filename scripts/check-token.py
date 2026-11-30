"""Run the CLS meter exchange with a software identity and a SoftHSM identity."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
OPENSSL = os.environ.get("SMGW_OPENSSL", "openssl")


def module_path(variable, candidates):
    override = os.environ.get(variable)
    for candidate in ([Path(override)] if override else candidates):
        if candidate.is_file():
            return candidate.resolve()
    raise SystemExit(f"Set {variable} to the installed module's absolute path.")


def build(target, *args):
    result = subprocess.run(
        ["cargo", "build", "--locked", "--message-format=json-render-diagnostics", *args],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True,
    )
    for line in result.stdout.splitlines():
        item = json.loads(line)
        if item["reason"] == "compiler-artifact" and item["target"]["name"] == target:
            if item["executable"]:
                return item["executable"]
    raise SystemExit(f"Cargo did not produce the {target} executable.")


def check():
    tool_env = {**os.environ, "OPENSSL_CONF": os.devnull}
    modules = Path(subprocess.check_output([OPENSSL, "version", "-m"], text=True, env=tool_env)
                   .strip().split('"')[1])
    provider = module_path("SMGW_PKCS11_PROVIDER", (
        directory / filename
        for directory in (modules, ROOT / "target/token-tools/build/src")
        for filename in ("pkcs11.so", "pkcs11.dylib")
    ))
    softhsm = module_path("SMGW_SOFTHSM_MODULE", [
        Path("/usr/lib/softhsm/libsofthsm2.so"),
        Path("/usr/lib64/pkcs11/libsofthsm2.so"),
        Path("/opt/homebrew/opt/softhsm/lib/softhsm/libsofthsm2.so"),
        Path("/usr/local/opt/softhsm/lib/softhsm/libsofthsm2.so"),
    ])
    # Build before loading any test providers. Supply their configuration only to
    # the fixture processes, keeping the parent's OpenSSL and token stores intact.
    xtask = build("xtask", "-p", "xtask")
    meter = build("mms_read", "-p", "smgw-cls", "--features", "simulator", "--example", "mms_read")
    with tempfile.TemporaryDirectory(prefix="smgw-token-") as path:
        work = Path(path)
        token_dir = work / "tokens"
        token_dir.mkdir()
        conf = work / "softhsm.conf"
        # Model a signing-only token. OpenSSL hashes the transcript and the
        # token signs that digest with its nonextractable ECDSA key.
        conf.write_text(f"directories.tokendir = {token_dir}\n"
                        "slots.mechanisms = CKM_EC_KEY_PAIR_GEN,CKM_ECDSA\n")
        pin = secrets.token_hex(8)
        pin_file = work / "pin"
        pin_file.write_text(pin + "\n")
        config = work / "openssl.cnf"
        config.write_text(f"""config_diagnostics = 1
openssl_conf = init
[init]
providers = providers
[providers]
default = default_provider
pkcs11 = pkcs11_provider
[default_provider]
activate = 1
[pkcs11_provider]
module = {provider}
pkcs11-module-path = {softhsm}
pkcs11-module-token-pin = file:{pin_file}
pkcs11-module-encode-provider-uri-to-pem = true
# The provider's own SoftHSM test profile uses these lifecycle settings.
pkcs11-module-quirks = no-deinit no-operation-state
activate = 1
""")
        env = {**tool_env, "SOFTHSM2_CONF": str(conf),
               "PKCS11_PROVIDER_MODULE": str(softhsm), "LC_ALL": "C"}
        env.pop("PKCS11_PROVIDER_DEBUG", None)

        def run(*command, reject=None):
            result = subprocess.run(command, env=env, cwd=ROOT, stdin=subprocess.DEVNULL,
                                    capture_output=True, text=True, timeout=60)
            if (result.returncode != (1 if reject else 0)
                    or (reject and reject not in result.stderr)):
                raise SystemExit(f"Unexpected exit {result.returncode} from {command[0]} {command[1]}:\n"
                                 f"{result.stdout}{result.stderr}")
            return result.stdout

        run("softhsm2-util", "--init-token", "--free", "--label", "smgw-fixture",
            "--so-pin", secrets.token_hex(8), "--pin", pin)
        objects = run("pkcs11-tool", "--module", softhsm, "--token-label", "smgw-fixture",
                      "--login", "--pin", pin, "--keypairgen", "--key-type", "EC:brainpoolP256r1",
                      "--id", "01", "--label", "han-gateway", "--usage-sign", "--sensitive")
        if "never extractable" not in objects:
            raise SystemExit("The fixture key must be generated on the token as never extractable.")
        env["OPENSSL_CONF"] = str(config)
        reference = work / "token.pem"
        run(OPENSSL, "pkey", "-in", "pkcs11:token=smgw-fixture;id=%01;type=private",
            "-out", reference)
        if reference.read_bytes().splitlines()[0] != b"-----BEGIN PKCS#11 PROVIDER URI-----":
            raise SystemExit("Expected a PKCS#11 key reference.")
        csr = work / "han.csr"
        run(OPENSSL, "req", "-new", "-sha256", "-subj", "/CN=smgw.test",
            "-key", reference, "-out", csr)
        software, token = work / "software-pki", work / "token-pki"
        run(xtask, "gen-pki", software)
        run(xtask, "gen-pki", token, "--han-gateway-csr", csr)
        key = token / "han/smgw.key.pem"
        with key.open("xb") as output:
            output.write(reference.read_bytes())
        for pki in (software, token):
            output = run(meter, pki)
            if "1250 W" not in output:
                raise SystemExit(f"Missing meter reading in {output!r}")
            print(f"{pki.name}: {output.strip()}")
        chain = token / "han/smgw.chain.pem"
        original_chain = chain.read_bytes()
        chain.write_bytes((software / "han/smgw.chain.pem").read_bytes())
        run(meter, token, reject="TLS certificate and signing key do not match")
        chain.write_bytes(original_chain)
        empty = work / "empty-tokens"
        empty.mkdir()
        conf.write_text(f"directories.tokendir = {empty}\n")
        run(meter, token, reject="unable to load TLS signing key")
        print("Mismatched key and absent token were both rejected.")


if __name__ == "__main__":
    os.umask(0o077)
    check()
