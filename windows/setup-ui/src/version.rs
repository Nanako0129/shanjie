//! Semantic version parsing and installed-state comparison for setup & maintain flows.
use std::cmp::Ordering;

/// Validated `(MAJOR, MINOR, PATCH)` within Windows Installer limits (`255.255.65535`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl Version {
    /// Parses strict `MAJOR.MINOR.PATCH` (no leading zeros, within 255.255.65535).
    pub fn parse_strict(s: &str) -> Result<Self, ()> {
        let mut parts = s.split('.');
        let a = parts.next().ok_or(())?;
        let b = parts.next().ok_or(())?;
        let c = parts.next().ok_or(())?;
        if parts.next().is_some() {
            return Err(());
        }
        let parse_part = |p: &str| -> Result<u16, ()> {
            if p.is_empty() || !p.bytes().all(|x| x.is_ascii_digit()) {
                return Err(());
            }
            if p.len() > 1 && p.starts_with('0') {
                return Err(());
            }
            p.parse::<u16>().map_err(|_| ())
        };
        let major = parse_part(a)?;
        let minor = parse_part(b)?;
        let patch = parse_part(c)?;
        if major > 255 || minor > 255 {
            return Err(());
        }
        Ok(Self { major, minor, patch })
    }

    /// Parses Windows Installer's `INSTALLPROPERTY_VERSIONSTRING`, which may carry 3 or 4 dotted numbers
    /// (`MAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH.BUILD`).
    pub fn parse_msi_version(s: &str) -> Result<Self, ()> {
        let trimmed = s.trim();
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() != 3 && parts.len() != 4 {
            return Err(());
        }
        let parse_num = |p: &str| -> Result<u16, ()> {
            if p.is_empty() || !p.bytes().all(|x| x.is_ascii_digit()) {
                return Err(());
            }
            p.parse::<u16>().map_err(|_| ())
        };
        let major = parse_num(parts[0])?;
        let minor = parse_num(parts[1])?;
        let patch = parse_num(parts[2])?;
        if parts.len() == 4 {
            let _ = parse_num(parts[3])?;
        }
        if major > 255 || minor > 255 {
            return Err(());
        }
        Ok(Self { major, minor, patch })
    }

    pub fn display(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Relationship between the embedded package version (`bundled`) and what is currently installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallRelation {
    /// Product is not installed on this computer.
    NotInstalled,
    /// An older version is installed (upgrade eligible).
    OlderInstalled { installed: Version, product_code: String },
    /// Exact same version is installed (same-version repair / uninstall eligible).
    SameInstalled { installed: Version, product_code: String },
    /// A newer version is installed (downgrade refused).
    NewerInstalled { installed: Version, product_code: String },
}

/// Classifies an installed product relative to `bundled`.
///
/// If a product code is present but its version string cannot be parsed, we conservatively
/// treat it as `NewerInstalled` (refuse silent downgrade) for setup or let maintain handle
/// repair/uninstall via `InstalledProduct` directly.
pub fn classify_for_setup(bundled: Version, installed: Option<(String, Option<Version>)>) -> InstallRelation {
    match installed {
        None => InstallRelation::NotInstalled,
        Some((product_code, Some(ver))) => match ver.cmp(&bundled) {
            Ordering::Less => InstallRelation::OlderInstalled { installed: ver, product_code },
            Ordering::Equal => InstallRelation::SameInstalled { installed: ver, product_code },
            Ordering::Greater => InstallRelation::NewerInstalled { installed: ver, product_code },
        },
        Some((product_code, None)) => InstallRelation::NewerInstalled {
            installed: Version { major: 255, minor: 255, patch: 65535 },
            product_code,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_compare_versions() {
        let v010 = Version::parse_strict("0.1.0").unwrap();
        let v091 = Version::parse_strict("0.9.1").unwrap();
        let v091_4 = Version::parse_msi_version("0.9.1.0").unwrap();
        assert_eq!(v091, v091_4);
        assert!(v010 < v091);
        assert_eq!(v091.display(), "0.9.1");
        assert!(Version::parse_strict("01.0.0").is_err());
        assert!(Version::parse_strict("256.0.0").is_err());
        assert!(Version::parse_msi_version("bad").is_err());
    }

    #[test]
    fn setup_relation_routes_all_four_cases() {
        let bundled = Version::parse_strict("0.9.1").unwrap();
        let pc = "{11111111-2222-3333-4444-555555555555}".to_owned();
        assert_eq!(classify_for_setup(bundled, None), InstallRelation::NotInstalled);
        assert_eq!(
            classify_for_setup(bundled, Some((pc.clone(), Some(Version::parse_strict("0.8.0").unwrap())))),
            InstallRelation::OlderInstalled { installed: Version { major: 0, minor: 8, patch: 0 }, product_code: pc.clone() }
        );
        assert_eq!(
            classify_for_setup(bundled, Some((pc.clone(), Some(bundled)))),
            InstallRelation::SameInstalled { installed: bundled, product_code: pc.clone() }
        );
        assert_eq!(
            classify_for_setup(bundled, Some((pc.clone(), Some(Version::parse_strict("1.0.0").unwrap())))),
            InstallRelation::NewerInstalled { installed: Version { major: 1, minor: 0, patch: 0 }, product_code: pc.clone() }
        );
        assert!(matches!(classify_for_setup(bundled, Some((pc, None))), InstallRelation::NewerInstalled { .. }));
    }
}
