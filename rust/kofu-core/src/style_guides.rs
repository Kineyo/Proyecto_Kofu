//! Embedded editorial style guides (`data/style_guides.kbin`) and template/topic detector.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::binary_store;

/// Compressed KBIN v1 binary of the embedded editorial style guides.
pub const STYLE_GUIDES_KBIN: &[u8] = include_bytes!("../data/style_guides.kbin");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StyleSectionSpec {
    pub title: String,
    pub objective: String,
    #[serde(default)]
    pub include_table: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StyleGuide {
    pub id: String,
    pub label: String,
    pub format: String,
    pub tone: String,
    pub required_sections: Vec<StyleSectionSpec>,
    pub rules: Vec<String>,
    pub forbidden_phrases: Vec<String>,
    pub table_guidance: String,
}

static PARSED_STYLE_GUIDES: OnceLock<Vec<StyleGuide>> = OnceLock::new();

/// Loads and caches all embedded editorial style guides from `style_guides.kbin`.
pub fn load_style_guides() -> &'static [StyleGuide] {
    PARSED_STYLE_GUIDES.get_or_init(|| {
        binary_store::decode_json_kbin(STYLE_GUIDES_KBIN)
            .expect("embedded style_guides.kbin must be valid KBIN JSON")
    })
}

/// Finds a style guide by exact `id`.
pub fn find_style_guide_by_id(id: &str) -> Option<&'static StyleGuide> {
    load_style_guides()
        .iter()
        .find(|g| g.id.eq_ignore_ascii_case(id))
}

fn fold_ascii_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' | 'Å' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            'ç' | 'Ç' => 'c',
            _ => ch.to_ascii_lowercase(),
        };
        out.push(mapped);
    }
    out
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Detects the most appropriate [`StyleGuide`] from template filename, topic, and format (`docx` | `pptx`).
pub fn detect_style_guide(
    template_name: Option<&str>,
    topic: &str,
    format: &str,
) -> &'static StyleGuide {
    let guides = load_style_guides();
    let is_pptx = format.eq_ignore_ascii_case("pptx") || format.eq_ignore_ascii_case("powerpoint");
    let tpl_low = template_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(fold_ascii_lower)
        .unwrap_or_default();
    let topic_low = fold_ascii_lower(topic);

    let pick = |id: &str| -> &'static StyleGuide {
        find_style_guide_by_id(id)
            .or_else(|| guides.iter().find(|g| g.format == if is_pptx { "pptx" } else { "docx" }))
            .unwrap_or(&guides[0])
    };

    // 0. Explicit override from the UI/CLI selector (`style:<id>`).
    if let Some(id) = tpl_low.strip_prefix("style:") {
        if let Some(g) = find_style_guide_by_id(id.trim()) {
            return g;
        }
    }

    if is_pptx {
        if contains_any(
            &tpl_low,
            &[
                "pitch",
                "startup",
                "corporativo",
                "ejecutiv",
                "negocio",
                "inversor",
                "comercial",
                "madison",
                "berlin",
            ],
        ) || contains_any(
            &topic_low,
            &[
                "pitch",
                "startup",
                "inversor",
                "inversion",
                "propuesta comercial",
                "plan de negocio",
                "junta directiva",
                "estrategia",
                "ventas",
            ],
        ) {
            return pick("pitch_deck");
        }
        return pick("generic_pptx");
    }

    // 1. Match explicit template naming conventions (`APA7_*`, `Tech_*`, `Corporativo_*`, etc.)
    if !tpl_low.is_empty() {
        if tpl_low.starts_with("apa7")
            || contains_any(&tpl_low, &["apa7", "apa_", "apa ", "academico", "tesis", "monografia", "articulo de opinion"])
        {
            return pick("apa7");
        }
        if tpl_low.starts_with("tech_")
            || contains_any(&tpl_low, &["tech_", "tecnic", "arquitectura", "software", "ingenieria", "devops"])
        {
            return pick("technical_arch");
        }
        if tpl_low.starts_with("corporativo_")
            || contains_any(&tpl_low, &["corporativo", "corporate", "ejecutiv", "negocio", "finanzas"])
        {
            return pick("corporate");
        }
        if tpl_low.starts_with("legal_")
            || contains_any(&tpl_low, &["legal", "juridic", "contrato", "compliance", "normativa"])
        {
            return pick("legal");
        }
        if tpl_low.starts_with("marketing_")
            || contains_any(&tpl_low, &["marketing", "campana", "seo", "branding", "publicidad"])
        {
            return pick("marketing");
        }
        if tpl_low.starts_with("edu_")
            || contains_any(&tpl_low, &["edu_", "educa", "pedagog", "docente", "syllabus", "guia_estudio"])
        {
            return pick("education");
        }
        if tpl_low.starts_with("institucional_")
            || contains_any(&tpl_low, &["institucional", "gobierno", "publico", "ministerio"])
        {
            return pick("institutional");
        }
        if tpl_low.starts_with("creativo_")
            || contains_any(&tpl_low, &["creativo", "editorial", "literario", "cronica", "narrativ"])
        {
            return pick("creative");
        }
        if tpl_low.starts_with("hr_")
            || contains_any(&tpl_low, &["hr_", "rrhh", "recursos_humanos", "talento", "onboarding"])
        {
            return pick("hr");
        }
    }

    // 2. Match topic keywords
    if contains_any(
        &topic_low,
        &[
            "apa",
            "tesis",
            "ensayo academico",
            "articulo cientifico",
            "monografia",
            "marco teorico",
            "revision bibliografica",
            "estado del arte",
            "investigacion cientifica",
        ],
    ) {
        return pick("apa7");
    }
    if contains_any(
        &topic_low,
        &[
            "arquitectura",
            "microservicio",
            "software",
            "devops",
            "kubernetes",
            "base de datos",
            "ciberseguridad",
            "criptografia",
            "api rest",
            "sistema distribuido",
            "inteligencia artificial",
            "aprendizaje automatico",
            "machine learning",
            "modelo de lenguaje",
            "agentes autonomos",
            "ingenieria",
        ],
    ) {
        return pick("technical_arch");
    }
    if contains_any(
        &topic_low,
        &[
            "contrato",
            "clausula",
            "legal",
            "juridic",
            "compliance",
            "propiedad intelectual",
            "derecho laboral",
            "reglamento",
            "normativa",
            "gdpr",
        ],
    ) {
        return pick("legal");
    }
    if contains_any(
        &topic_low,
        &[
            "marketing",
            "seo",
            "posicionamiento",
            "campana",
            "branding",
            "embudo",
            "conversion",
            "redes sociales",
            "publicidad",
        ],
    ) {
        return pick("marketing");
    }
    if contains_any(
        &topic_low,
        &[
            "pedagog",
            "evaluacion educativa",
            "curriculo",
            "plan de clase",
            "didactica",
            "aprendizaje",
            "docente",
            "syllabus",
        ],
    ) {
        return pick("education");
    }
    if contains_any(
        &topic_low,
        &[
            "institucional",
            "gobierno",
            "politica publica",
            "sector publico",
            "salud publica",
            "administracion publica",
            "municipal",
        ],
    ) {
        return pick("institutional");
    }
    if contains_any(
        &topic_low,
        &[
            "creativo",
            "cuento",
            "novela",
            "guion",
            "relato",
            "cronica",
            "ensayo literario",
            "narrativa",
        ],
    ) {
        return pick("creative");
    }
    if contains_any(
        &topic_low,
        &[
            "recursos humanos",
            "rrhh",
            "reclutamiento",
            "talento",
            "onboarding",
            "clima laboral",
            "evaluacion de desempeno",
        ],
    ) {
        return pick("hr");
    }
    if contains_any(
        &topic_low,
        &[
            "plan de negocio",
            "corporativo",
            "ejecutivo",
            "finanzas",
            "dafo",
            "foda",
            "kpi",
            "roi",
            "auditoria",
            "gobierno corporativo",
            "transformacion digital",
            "gestion de proyectos",
            "scrum",
            "estrategia empresarial",
        ],
    ) {
        return pick("corporate");
    }

    pick("generic_word")
}
