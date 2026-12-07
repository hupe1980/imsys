//! The built desk, loaded once at start. A request is an exact lookup in a
//! map of the files that were inside the directory, so no request path, however
//! encoded, reaches the file system.
use crate::problem;
use axum::{
    body::Body,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{collections::HashMap, fs, io, path::Path};

/// The desk's build is a few hundred KiB; this bounds a wrong `--desk` path.
const LIMIT: u64 = 16 * 1024 * 1024;

/// The built desk, read into memory once; a request never touches the file system.
pub struct DeskFiles {
    files: HashMap<String, (&'static str, Vec<u8>)>,
}

impl DeskFiles {
    /// Load every regular file below `dir`. A symlink, a non-UTF-8 name or a
    /// missing `index.html` refuses the start, naming the path.
    pub fn load(dir: &Path) -> io::Result<Self> {
        let mut files = HashMap::new();
        let mut total = 0;
        walk(dir, "", &mut files, &mut total)?;
        if !files.contains_key("/index.html") {
            return Err(io::Error::other(format!(
                "{} has no index.html; build the desk with `just desk`",
                dir.display()
            )));
        }
        Ok(Self { files })
    }

    /// Answer `GET` or `HEAD` for `path` by exact lookup; `/` is `index.html`.
    pub fn answer(&self, method: &Method, path: &str) -> Response {
        let key = if path == "/" { "/index.html" } else { path };
        let Some((kind, bytes)) = self.files.get(key) else {
            return problem(StatusCode::NOT_FOUND, "No such page.").into_response();
        };
        if method != Method::GET && method != Method::HEAD {
            let mut response = problem(
                StatusCode::METHOD_NOT_ALLOWED,
                "This resource does not accept that method.",
            )
            .into_response();
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET,HEAD"));
            return response;
        }
        let cache = if key.starts_with("/assets/") {
            // Vite names these by content hash.
            "public, max-age=31536000, immutable"
        } else {
            "no-store"
        };
        let body = if method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(bytes.clone())
        };
        (
            [
                (header::CONTENT_TYPE, *kind),
                (header::CACHE_CONTROL, cache),
            ],
            body,
        )
            .into_response()
    }
}

fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut HashMap<String, (&'static str, Vec<u8>)>,
    total: &mut u64,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = fs::symlink_metadata(&path)?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other(format!("{} is not UTF-8", path.display())))?;
        let key = format!("{prefix}/{name}");
        if kind.is_symlink() {
            return Err(io::Error::other(format!(
                "{} is a symlink; the desk serves regular files only",
                path.display()
            )));
        } else if kind.is_dir() {
            walk(&path, &key, files, total)?;
        } else if kind.is_file() {
            *total += kind.len();
            if *total > LIMIT {
                return Err(io::Error::other(format!(
                    "{} holds more than 16 MiB; is it the desk build?",
                    dir.display()
                )));
            }
            files.insert(key, (content_type(name), fs::read(&path)?));
        }
    }
    Ok(())
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> (tempfile::TempDir, DeskFiles) {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("secret"), "do not serve").unwrap();
        let dir = root.path().join("dist");
        fs::create_dir_all(dir.join("assets")).unwrap();
        fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        fs::write(dir.join("assets/app-1a2b.js"), "export {}").unwrap();
        let files = DeskFiles::load(&dir).unwrap();
        (root, files)
    }

    #[test]
    fn serves_only_files_that_were_inside_the_directory() {
        let (_root, files) = desk();
        let get = |path| files.answer(&Method::GET, path).status();
        assert_eq!(get("/"), StatusCode::OK);
        assert_eq!(get("/index.html"), StatusCode::OK);
        assert_eq!(get("/assets/app-1a2b.js"), StatusCode::OK);
        for escape in [
            "/../secret",
            "/%2e%2e/secret",
            "/assets/..%2fsecret",
            "/assets/../../secret",
            "//secret",
            "/assets",
        ] {
            assert_eq!(get(escape), StatusCode::NOT_FOUND, "{escape}");
        }
        assert_eq!(
            files.answer(&Method::POST, "/").status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[test]
    fn hashed_assets_are_immutable_and_the_page_is_not_stored() {
        let (_root, files) = desk();
        let cache =
            |path| files.answer(&Method::GET, path).headers()[header::CACHE_CONTROL].clone();
        assert_eq!(cache("/"), "no-store");
        assert_eq!(
            cache("/assets/app-1a2b.js"),
            "public, max-age=31536000, immutable"
        );
        let page = files.answer(&Method::GET, "/");
        assert_eq!(
            page.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
    }

    #[test]
    fn refuses_a_directory_without_index_or_with_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let error = DeskFiles::load(root.path()).err().unwrap();
        assert!(error.to_string().contains("index.html"));
        fs::write(root.path().join("index.html"), "x").unwrap();
        fs::write(root.path().join("outside"), "x").unwrap();
        let dist = root.path().join("dist");
        fs::create_dir(&dist).unwrap();
        fs::write(dist.join("index.html"), "x").unwrap();
        std::os::unix::fs::symlink(root.path().join("outside"), dist.join("link")).unwrap();
        let error = DeskFiles::load(&dist).err().unwrap();
        assert!(error.to_string().contains("symlink"));
    }
}
