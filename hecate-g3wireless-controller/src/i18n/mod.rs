//! Localization boundary.
//!
//! State and controller code carry typed values ([`crate::message`],
//! [`crate::state`]); this module turns them into text in the selected
//! language. It is used only by the window projection
//! ([`crate::state::project`]), the confirmation dialog, the file picker and
//! the CLI.
//!
//! - Fluent catalogs live in `i18n/<language>/hecate-g3wireless-controller.ftl`
//!   and are embedded with `rust-embed`; `en-US` is the fallback language.
//! - One loader exists per [`Locale`]; rendering is a pure function of the
//!   locale and the value, so a state carrying its locale projects
//!   deterministically and a locale change re-projects every text.
//! - [`texts`] fills the Slint `Texts` global with the static window strings.

mod render;
pub mod texts;

use std::sync::LazyLock;

use i18n_embed::fluent::{fluent_language_loader, FluentLanguageLoader};
use i18n_embed::{DesktopLanguageRequester, I18nAssets, LanguageLoader};
use rust_embed::RustEmbed;
use unic_langid::LanguageIdentifier;

pub use self::render::{
    battery_text, confirm_prompt, device_identity, device_name, device_title, eq_gain_text,
    eq_q_text, firmware_size_text, flash_log_text, flash_stage_line, list_text, quirk_ports_line,
    ufw_chip_text, ufw_integrity_text, ufw_loaders_text, ufw_variants_text, ConfirmText, Localize,
};

/// The embedded Fluent catalogs.
#[derive(RustEmbed)]
#[folder = "i18n/"]
pub struct Localizations;

/// A language the catalogs provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Locale {
    #[default]
    EnUs,
    ZhCn,
}

impl Locale {
    pub const ALL: [Self; 2] = [Self::EnUs, Self::ZhCn];

    /// BCP 47 tag, also the catalog directory name.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::ZhCn => "zh-CN",
        }
    }

    pub fn langid(self) -> LanguageIdentifier {
        self.tag().parse().expect("static language tag")
    }

    /// The catalog that serves `language`: Chinese variants use the
    /// Simplified Chinese catalog, everything else English.
    pub fn from_langid(language: &LanguageIdentifier) -> Self {
        if language.language.as_str() == "zh" {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::EnUs => 0,
            Self::ZhCn => 1,
        }
    }
}

/// The language choice offered in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LanguagePreference {
    /// Follow the operating system's language list.
    #[default]
    System,
    Fixed(Locale),
}

impl LanguagePreference {
    /// Selector order of the window's language list.
    pub const ALL: [Self; 3] = [
        Self::System,
        Self::Fixed(Locale::EnUs),
        Self::Fixed(Locale::ZhCn),
    ];

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|preference| *preference == self)
            .unwrap_or(0)
    }

    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
    }

    /// The locale this preference selects on a system whose language
    /// resolves to `system`.
    pub const fn resolve(self, system: Locale) -> Locale {
        match self {
            Self::System => system,
            Self::Fixed(locale) => locale,
        }
    }
}

/// A loader for `locale` from `assets`, with the fallback catalog behind it:
/// a message missing from `locale` renders in en-US. Directional isolation
/// marks are disabled after loading, so interpolated values stay plain text.
fn build_loader(assets: &dyn I18nAssets, locale: Locale) -> FluentLanguageLoader {
    let loader: FluentLanguageLoader = fluent_language_loader!();
    loader
        .load_languages(assets, &[locale.langid()])
        .expect("embedded Fluent catalogs load");
    loader.set_use_isolating(false);
    loader
}

static LOADERS: LazyLock<[FluentLanguageLoader; 2]> =
    LazyLock::new(|| Locale::ALL.map(|locale| build_loader(&Localizations, locale)));

/// The shared loader of `locale`.
pub fn loader(locale: Locale) -> &'static FluentLanguageLoader {
    &LOADERS[locale.index()]
}

/// Negotiate `requested` (most preferred first) against the embedded
/// catalogs; the fallback language wins when nothing matches.
pub fn negotiate(requested: &[LanguageIdentifier]) -> Locale {
    let probe: FluentLanguageLoader = fluent_language_loader!();
    i18n_embed::select(&probe, &Localizations, requested)
        .ok()
        .and_then(|selected| selected.first().map(Locale::from_langid))
        .unwrap_or_default()
}

/// The locale the operating system asks for.
pub fn system_locale() -> Locale {
    negotiate(&DesktopLanguageRequester::requested_languages())
}

#[cfg(test)]
mod tests;
