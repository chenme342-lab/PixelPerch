//! Sections of the Wallpapers tab (Wallpaper Engine categories) and the
//! shared picture card model.

use serde::{Deserialize, Deserializer, Serialize};

pub const THUMB: (u32, u32) = (320, 180);

/// One row of chips in the Wallpapers tab, in this order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Workshop,
    Scene,
    Video,
    Web,
    Default,
}

impl<'de> Deserialize<'de> for Section {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "scene" => Section::Scene,
            "video" => Section::Video,
            "web" => Section::Web,
            "default" => Section::Default,
            // Legacy static-wallpaper section names fall back cleanly to Workshop.
            _ => Section::Workshop,
        })
    }
}

/// Every section with its name in config.toml and on its chip (English:
/// `tr` where shown).
pub const SECTIONS: [(Section, &str, &str); 5] = [
    (Section::Workshop, "workshop", k!("Workshop")),
    (Section::Scene, "scene", k!("Scene")),
    (Section::Video, "video", k!("Video")),
    (Section::Web, "web", k!("Web")),
    (Section::Default, "default", k!("Default")),
];

impl Section {
    fn entry(self) -> (Section, &'static str, &'static str) {
        SECTIONS.into_iter().find(|s| s.0 == self).unwrap_or(SECTIONS[0])
    }

    pub fn name(self) -> &'static str {
        self.entry().1
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// Wallpaper Engine entry id (`ws-<id>` or `def-<name>`).
    pub id: String,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_a_config_name_and_legacy_names_fall_back() {
        for (s, name, _) in SECTIONS {
            let parsed: Section = toml::from_str(&format!("from = \"{name}\""))
                .map(|v: toml::Value| Section::deserialize(v["from"].clone()).unwrap())
                .unwrap();
            assert_eq!(parsed, s);
            assert_eq!(s.name(), name);
        }
        let legacy: Section = serde_json::from_str("\"calm\"").unwrap();
        assert_eq!(legacy, Section::Workshop);
    }
}
