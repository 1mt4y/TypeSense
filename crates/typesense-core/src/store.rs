//! Persistence for the personalization overlay (custom replacements, blocklist,
//! learned words) as JSON next to the config file.

use std::path::Path;

use typesense_engine::Personalization;

use crate::CoreError;

/// Load personalization from `path`, or return an empty overlay if absent.
pub fn load(path: &Path) -> Result<Personalization, CoreError> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(serde_json::from_str(&s)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Personalization::new()),
        Err(e) => Err(CoreError::Io(e)),
    }
}

/// Persist personalization to `path` (pretty JSON), creating parents as needed.
pub fn save(path: &Path, perso: &Personalization) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let s = serde_json::to_string_pretty(perso)?;
    std::fs::write(path, s)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_via_tempfile() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("typesense-store-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("perso.json");

        let mut p = Personalization::new();
        p.add_custom("stp", "s'il te plaît");
        p.block("ca");
        p.learn("gpu", 5.0);
        save(&path, &p).unwrap();

        let back = load(&path).unwrap();
        assert_eq!(back.custom_for("stp"), Some("s'il te plaît"));
        assert!(back.is_blocked("ca"));
        assert!(back.is_learned("gpu"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_is_empty() {
        let p = load(Path::new("/nonexistent/typesense/perso.json")).unwrap();
        assert!(p.custom_for("x").is_none());
    }
}
