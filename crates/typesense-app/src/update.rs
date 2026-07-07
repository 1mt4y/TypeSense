//! Update checking.
//!
//! Version comparison (below) is pure and unit-tested. The actual network
//! check + download lives behind the `updater` cargo feature (via the
//! `self_update` crate against GitHub Releases), so the default build has no
//! HTTP dependency.

/// The version this binary was built as.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Parse a `major.minor.patch` string (ignoring any pre-release/build suffix)
/// into a comparable tuple.
fn parse(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim_start_matches('v');
    let core = core.split(['-', '+']).next().unwrap_or(core);
    let mut it = core.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().unwrap_or("0").parse().ok()?;
    let patch = it.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Whether `candidate` is a strictly newer version than `current`.
pub fn is_newer(current: &str, candidate: &str) -> bool {
    match (parse(current), parse(candidate)) {
        (Some(c), Some(n)) => n > c,
        _ => false,
    }
}

/// Check GitHub Releases for a newer version and, if found, download and stage
/// the installer. Only compiled with the `updater` feature.
#[cfg(feature = "updater")]
pub fn check_and_update() -> anyhow::Result<bool> {
    use self_update::cargo_crate_version;

    let status = self_update::backends::github::Update::configure()
        .repo_owner("tmi21")
        .repo_name("TypeSense")
        .bin_name("typesense")
        .current_version(cargo_crate_version!())
        .show_download_progress(false)
        .build()?
        .update()?;
    Ok(status.updated())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_newer_versions() {
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("0.9.9", "1.0.0"));
        assert!(is_newer("1.2.3", "v1.2.4"));
    }

    #[test]
    fn rejects_same_or_older() {
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.1.9"));
    }

    #[test]
    fn ignores_prerelease_suffix() {
        assert!(!is_newer("1.0.0", "1.0.0-rc1"));
        assert!(is_newer("1.0.0", "1.0.1-beta"));
    }

    #[test]
    fn malformed_is_safe() {
        assert!(!is_newer("garbage", "1.0.0"));
        assert!(!is_newer("1.0.0", "not-a-version"));
    }
}
