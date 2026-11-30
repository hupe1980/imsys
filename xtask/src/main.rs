#![forbid(unsafe_code)]

mod device_info;
mod device_info_lab;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "Usage: cargo run -p xtask -- gen-pki [DIRECTORY [--han-gateway-csr REQUEST.pem]]\n\nGenerate fresh Brainpool test identities for the HAN, WAN and management sessions.\nThe output directory must be new. Default: target/test-pki\n\nUsage: cargo run -p xtask -- device-info --help\nVerify a pinned gateway device-information example or check lab prerequisites.";

fn run() -> xtask::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("--help" | "-h") => println!("{HELP}"),
        Some("device-info") => return device_info::run(args),
        Some("gen-pki") => {
            let path = args
                .next()
                .map_or_else(|| PathBuf::from("target/test-pki"), PathBuf::from);
            if path == std::path::Path::new("--help") || path == std::path::Path::new("-h") {
                println!("{HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            let result = match (args.next(), args.next(), args.next()) {
                (None, None, None) => xtask::generate(&path),
                (Some(option), Some(file), None) if option == "--han-gateway-csr" => {
                    let csr = openssl::x509::X509Req::from_pem(&std::fs::read(file)?)?;
                    xtask::generate_with_han_gateway_csr(&path, &csr)
                }
                _ => return Err(HELP.into()),
            };
            result.map_err(|e| format!("{}: {e}", path.display()))?;
            println!(
                "Generated HAN, WAN and management fixtures in {}",
                path.display()
            );
        }
        _ => return Err(HELP.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}
