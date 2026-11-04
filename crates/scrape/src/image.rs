//! Provider artwork downloaded once into a store directory, named after the
//! provider's own file name so a second fetch is a no-op.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::http::{Http, Request};

/// The last path segment of an image URL or TMDB image path, if it is a
/// plain file name.
pub fn file_name(url_or_path: &str) -> Option<&str> {
    let name = url_or_path.rsplit('/').next()?;
    let name = name.split(['?', '#']).next()?;
    (!name.is_empty() && !name.starts_with('.') && !name.contains('\\')).then_some(name)
}

/// Fetches `url` into `store/name` unless it is already there.
pub async fn fetch(
    http: &dyn Http,
    url: &str,
    store: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    if file_name(name) != Some(name) {
        return Err(format!("unexpected image name {name:?}"));
    }
    let file = store.join(name);
    if file.is_file() {
        return Ok(file);
    }
    let res = http.get(Request::get(url.to_owned())).await?;
    if res.status != 200 || res.body.is_empty() {
        return Err(format!("{url} answered {}", res.status));
    }
    tokio::fs::create_dir_all(store)
        .await
        .map_err(|e| e.to_string())?;
    // Two requests for one still can race; each writes its own part file.
    static PART: AtomicU64 = AtomicU64::new(0);
    let tmp = store.join(format!(
        ".{name}.{}.part",
        PART.fetch_add(1, Ordering::Relaxed)
    ));
    tokio::fs::write(&tmp, &res.body)
        .await
        .map_err(|e| e.to_string())?;
    tokio::fs::rename(&tmp, &file)
        .await
        .map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_file_names() {
        assert_eq!(file_name("/abc.jpg"), Some("abc.jpg"));
        assert_eq!(
            file_name(
                "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/bx140960-x.jpg?v=1"
            ),
            Some("bx140960-x.jpg")
        );
        assert_eq!(file_name("https://x/"), None);
        assert_eq!(file_name("/.hidden"), None);
    }
}
