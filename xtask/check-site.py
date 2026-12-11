"""Check the assembled site: pages, links into the Rust API, and the published schemas."""
from html.parser import HTMLParser
import json
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit
from xml.etree import ElementTree
import tomllib


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids = set()
        self.refs = []
        self.canonical = None
        self.description = None
        self.structured = []
        self._json = False
        self.feed(path.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.add(attrs["id"])
        if tag == "meta" and attrs.get("name") == "description":
            self.description = attrs.get("content")
        if tag == "link" and attrs.get("rel") == "canonical":
            self.canonical = attrs.get("href")
        self._json = tag == "script" and attrs.get("type") == "application/ld+json"
        for attribute in ("href", "src"):
            if attrs.get(attribute):
                self.refs.append(attrs[attribute])

    def handle_data(self, data):
        if self._json:
            self.structured.append(json.loads(data))
            self._json = False


def main():
    root = Path(__file__).resolve().parents[1]
    output = root / "target/site"
    base = tomllib.loads((root / "site/config.toml").read_text())["base_url"].rstrip("/") + "/"
    sitemap = ElementTree.parse(output / "sitemap.xml")
    indexed = {node.text for node in sitemap.findall(".//{*}loc")}
    seen = {}

    def read(path):
        if path not in seen:
            seen[path] = Page(path)
        return seen[path]

    pages = [output / "index.html", *sorted((output / "guide").rglob("index.html"))]
    for path in pages:
        route = path.parent.relative_to(output).as_posix()
        route = "" if route == "." else route + "/"
        page = read(path)
        url = base + route
        if url not in indexed or page.canonical != url or not page.description or not page.structured:
            raise SystemExit(f"{path}: check sitemap, canonical URL, description and structured data")
        if len(page.description) > 160:
            raise SystemExit(f"{path}: search results cut a description after 160 characters")
        for ref in page.refs:
            resolved = urlsplit(urljoin(url, ref))
            if resolved.netloc != urlsplit(base).netloc:
                continue
            prefix = urlsplit(base).path
            if not resolved.path.startswith(prefix):
                if urlsplit(ref).netloc:
                    continue  # another project on the same Pages host
                raise SystemExit(f"{path}: link leaves project base: {ref}")
            target = output / unquote(resolved.path[len(prefix):])
            if target.is_dir():
                target /= "index.html"
            if not target.is_file():
                raise SystemExit(f"{path}: missing target: {ref}")
            if resolved.fragment and unquote(resolved.fragment) not in read(target).ids:
                raise SystemExit(f"{path}: missing anchor: {ref}")
    print(f"{len(pages)} pages, sitemap, canonical URLs and local API links verified.")
    check_schemas(root, output, base)
    check_readmes(root)


def check_readmes(root):
    """Relative links and images in tracked Markdown outside the site resolve to a file or directory."""
    files = subprocess.check_output(["git", "ls-files", "*.md"], text=True, cwd=root).split()
    for name in files:
        if name.startswith("site/content/"):
            continue
        path = root / name
        for target in re.findall(
            r"""(?:\]\(|(?:href|src|srcset)=")([^)\s#"]+)""", path.read_text(encoding="utf-8")
        ):
            if not re.match(r"[a-z]+:", target) and not (path.parent / target).exists():
                raise SystemExit(f"{name}: missing link target {target}")


def check_schemas(root, output, base):
    """Each published schema keeps its URL and bytes: consumers route by these dataschema URLs (SR-006)."""
    schemas = root / "schemas"
    files = sorted(p for p in schemas.rglob("*.json") if p.is_file())
    for source in files:
        published = output / "contracts" / source.relative_to(schemas)
        if not published.is_file() or published.read_bytes() != source.read_bytes():
            raise SystemExit(f"{published}: missing or differs from {source.relative_to(root)}")
    urls = {base + "contracts/api/v1/openapi.json"}
    for example in (schemas / "events/v1/examples").glob("*.json"):
        schema = json.loads(example.read_text())["dataschema"]
        if schema.startswith(base):
            urls.add(schema)
    for url in sorted(urls):
        if not (output / url[len(base):]).is_file():
            raise SystemExit(f"{url}: named by the catalogue or API but not published")
    print(f"{len(files)} schema files and {len(urls)} schema URLs published unchanged.")


if __name__ == "__main__":
    main()
