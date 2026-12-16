//! Application localization support backed by `rust-i18n` and `locales/*.yml`.
use serde::{Deserialize, Serialize};

/// Supported UI languages.
///
/// Add new variants here and a matching `<code >.yml` file in `locales/`
/// to enable additional languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Sk,
    Cs,
}

#[allow(dead_code)]
impl Language {
    pub const ALL: [Language; 3] = [Language::En, Language::Sk, Language::Cs];

    pub const fn code(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Sk => "sk",
            Language::Cs => "cs",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::Sk => "Slovenčina",
            Language::Cs => "Čeština",
        }
    }
}

/// Apply the selected language across both `nightdb-app` and `nightdb-core`.
pub fn set_language(lang: Language) {
    let code = lang.code();
    rust_i18n::set_locale(code);
    nightdb_core::i18n::set_locale(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_resolve_to_english_not_keys() {
        set_language(Language::En);
        let locales = rust_i18n::available_locales!();
        for code in ["en", "sk", "cs"] {
            assert!(
                locales.iter().any(|l| l == code),
                "expected '{code}' in available_locales, got: {locales:?}"
            );
        }
        assert_eq!(rust_i18n::t!("mcp.ui.turn_off"), "Stop");
        assert_eq!(rust_i18n::t!("mcp.ui.mcp_settings"), "MCP Settings");
        assert_eq!(rust_i18n::t!("mcp.ui.monitor_title"), "LIVE MCP QUERY MONITOR & LOG");
        assert_eq!(rust_i18n::t!("settings.language"), "Language");
        assert_eq!(
            nightdb_core::mcp::McpApprovalPolicy::AutoApproveReadOnly.label(),
            "Read-Only Auto (SELECT / find)"
        );
        assert_eq!(
            nightdb_core::mcp::McpApprovalPolicy::AutoApproveReadOnly.short_tag(),
            "RECOMMENDED FOR AI"
        );

        set_language(Language::Sk);
        assert_eq!(rust_i18n::t!("mcp.ui.turn_off"), "Vypnúť");
        assert_eq!(rust_i18n::t!("settings.language"), "Jazyk");
        assert_eq!(
            nightdb_core::mcp::McpApprovalPolicy::AutoApproveReadOnly.label(),
            "Iba SELECT a čítanie"
        );

        set_language(Language::Cs);
        assert_eq!(rust_i18n::t!("mcp.ui.turn_off"), "Vypnout");
        assert_eq!(rust_i18n::t!("settings.language"), "Jazyk");
        assert_eq!(
            nightdb_core::mcp::McpApprovalPolicy::AutoApproveReadOnly.label(),
            "Pouze SELECT a čtení"
        );

        set_language(Language::En);
    }
}

