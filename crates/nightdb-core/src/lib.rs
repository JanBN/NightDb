rust_i18n::i18n!("../../locales", fallback = "en");

pub mod i18n {
    pub fn set_locale(locale: &str) {
        rust_i18n::set_locale(locale);
    }

    pub fn locale() -> String {
        rust_i18n::locale().to_string()
    }
}

pub mod changes;
pub mod conn_crypto;
pub mod conn_importers;
pub mod conn_transfer;
pub mod db_admin;
pub mod driver;
pub mod dump;
pub mod er_diagram;
pub mod export;
pub mod filter;
pub mod mcp;
pub mod model;
pub mod mongo;
pub mod mongo_debug;
pub mod query_designer;
pub mod search;
pub mod sql;
pub mod table_join;
pub mod write_guard;
