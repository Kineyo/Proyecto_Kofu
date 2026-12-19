//! Shared document size profiles and writing-style selection (CLI TUI + HTTP bridge).

use serde::{Deserialize, Serialize};

use crate::style_guides::load_style_guides;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DocSize {
    Short,
    #[default]
    Standard,
    Extended,
    Exhaustive,
}

impl DocSize {
    pub const ALL: [DocSize; 4] = [
        DocSize::Short,
        DocSize::Standard,
        DocSize::Extended,
        DocSize::Exhaustive,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Standard => "standard",
            Self::Extended => "extended",
            Self::Exhaustive => "exhaustive",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Short => "Corto",
            Self::Standard => "Estándar",
            Self::Extended => "Extenso",
            Self::Exhaustive => "Exhaustivo",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Short => "Brief · ~400-600 palabras · 4-5 diapositivas",
            Self::Standard => "Reporte · ~1,200-1,800 palabras · 6-8 diapositivas",
            Self::Extended => "Informe completo · ~2,500-3,500 palabras · 10-12 diapositivas",
            Self::Exhaustive => "Tesis / monografía · ~4,500+ palabras · 14-16 diapositivas",
        }
    }

    pub fn target_words(self) -> (u32, u32) {
        match self {
            Self::Short => (400, 600),
            Self::Standard => (1200, 1800),
            Self::Extended => (2500, 3500),
            Self::Exhaustive => (4500, 6000),
        }
    }

    pub fn target_slides(self) -> (u32, u32) {
        match self {
            Self::Short => (4, 5),
            Self::Standard => (6, 8),
            Self::Extended => (10, 12),
            Self::Exhaustive => (14, 16),
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let low = id.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|s| s.id() == low || s.label().eq_ignore_ascii_case(&low))
    }

    /// Spanish directive appended to the topic so the pipeline honours the requested length.
    pub fn directive(self, is_pptx: bool) -> String {
        if is_pptx {
            let (a, b) = self.target_slides();
            format!("Extensión objetivo: entre {a} y {b} diapositivas.")
        } else {
            let (a, b) = self.target_words();
            format!("Extensión objetivo: entre {a} y {b} palabras en total.")
        }
    }

    /// Returns `topic` extended with the size directive.
    pub fn apply_to_topic(self, topic: &str, is_pptx: bool) -> String {
        format!("{} ({})", topic.trim(), self.directive(is_pptx))
    }
}

/// Writing styles available for `docx` or `pptx` as `(id, label)`.
pub fn style_options(is_pptx: bool) -> Vec<(String, String)> {
    let fmt = if is_pptx { "pptx" } else { "docx" };
    load_style_guides()
        .iter()
        .filter(|g| g.format == fmt)
        .map(|g| (g.id.clone(), g.label.clone()))
        .collect()
}

/// Template hint understood by `detect_style_guide` to force a specific style id.
pub fn style_template_hint(style_id: &str) -> String {
    format!("style:{style_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_doc_size_profiles() {
        assert_eq!(DocSize::default(), DocSize::Standard);
        assert_eq!(DocSize::from_id("Extenso"), Some(DocSize::Extended));
        assert_eq!(DocSize::from_id("short"), Some(DocSize::Short));
        assert!(DocSize::Exhaustive.target_words().0 >= 4500);
        let t = DocSize::Short.apply_to_topic("IA", false);
        assert!(t.contains("400") && t.starts_with("IA"));
        assert!(DocSize::Short.directive(true).contains("diapositivas"));
    }

    #[test]
    fn test_style_options_by_format() {
        assert!(style_options(false).iter().any(|(id, _)| id == "apa7"));
        assert!(style_options(true).iter().any(|(id, _)| id == "pitch_deck"));
        assert_eq!(style_template_hint("legal"), "style:legal");
    }
}
