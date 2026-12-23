//! Portable, credential-free manifests. Binary packages and login files
//! are never copied; formulae are reinstalled at the destination prefix.

use crate::{brew, profile::{validate_name, Profile}, Result};
use std::{fs, io::Write, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub name: String,
    pub with_brew: bool,
    pub formulas: Vec<String>,
}

impl Snapshot {
    pub fn capture(profile: &Profile) -> Result<Self> {
        let with_brew = profile.has_brew();
        let formulas = if with_brew { brew::formulas(profile)? } else { Vec::new() };
        Ok(Self { name: profile.name.clone(), with_brew, formulas })
    }

    pub fn encode(&self) -> String {
        let mut out = format!("envbox-v1\nname={}\nbrew={}\n",
                              self.name, if self.with_brew { "yes" } else { "no" });
        for formula in &self.formulas {
            out.push_str(&format!("formula={formula}\n"));
        }
        out
    }

    pub fn decode(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        if lines.next() != Some("envbox-v1") {
            return Err("Invalid manifest version".into());
        }
        let name = lines.next().and_then(|l| l.strip_prefix("name="))
            .ok_or("Missing manifest name")?;
        validate_name(name)?;
        let with_brew = match lines.next() {
            Some("brew=yes") => true,
            Some("brew=no") => false,
            _ => return Err("Invalid brew field".into()),
        };
        let mut formulas = Vec::new();
        for line in lines {
            let formula = line.strip_prefix("formula=").ok_or("Unknown manifest field")?;
            if !with_brew || !brew::valid_formula(formula) {
                return Err(format!("Invalid manifest formula: {formula}").into());
            }
            if !formulas.iter().any(|f| f == formula) {
                formulas.push(formula.to_owned());
            }
        }
        Ok(Self { name: name.to_owned(), with_brew, formulas })
    }

    pub fn read(path: &Path) -> Result<Self> {
        Self::decode(&fs::read_to_string(path)?)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        // Avoid overwriting an existing manifest, even by accident.
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(self.encode().as_bytes())?;
        Ok(())
    }

    pub fn recreate(&self, name: &str) -> Result<Profile> {
        let profile = Profile::create(name)?;
        // Keep the requested manifest for reference if network/install fails.
        self.write(&profile.dir.join("restore.envbox"))?;
        if self.with_brew {
            brew::install(&profile)?;
            brew::restore(&profile, &self.formulas)?;
        }
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_manifest() {
        let data = Snapshot { name: "work".into(), with_brew: true,
                              formulas: vec!["gh".into(), "node@22".into()] };
        assert_eq!(Snapshot::decode(&data.encode()).unwrap(), data);
    }

    #[test]
    fn rejects_unsafe_manifest() {
        for text in [
            "wrong\nname=work\nbrew=no\n",
            "envbox-v1\nname=../foo\nbrew=no\n",
            "envbox-v1\nname=work\nbrew=yes\nformula=--cask\n",
            "envbox-v1\nname=work\nbrew=no\nformula=gh\n",
        ] {
            assert!(Snapshot::decode(text).is_err());
        }
    }
}
