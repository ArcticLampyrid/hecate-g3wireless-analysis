//! The Slint `Texts` global: static window strings rendered from the catalog.
//!
//! Every string property `foo-bar` of `Texts` (`ui/i18n.slint`) is the
//! catalog message `ui-foo-bar`. The `.slint` defaults are the English text,
//! and the tests keep them equal to the en-US catalog.

use i18n_embed::fluent::FluentLanguageLoader;
use i18n_embed_fl::fl;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::common::{PromptVolume, OFF_TIMER_MINUTES};
use crate::i18n::LanguagePreference;
use crate::{AppWindow, AutoOffOption, Texts};

/// One string property of `Texts`.
struct TextEntry {
    setter: &'static str,
    set: for<'a> fn(&Texts<'a>, SharedString),
    get: for<'a> fn(&Texts<'a>) -> SharedString,
}

impl TextEntry {
    /// `set_foo_bar` -> `ui-foo-bar`.
    fn key(&self) -> String {
        format!(
            "ui-{}",
            self.setter.trim_start_matches("set_").replace('_', "-")
        )
    }
}

macro_rules! text_table {
    ($($setter:ident / $getter:ident),* $(,)?) => {
        fn entries() -> Vec<TextEntry> {
            vec![$(TextEntry {
                setter: stringify!($setter),
                set: |texts, value| texts.$setter(value),
                get: |texts| texts.$getter(),
            }),*]
        }
    };
}

text_table! {
    set_app_title / get_app_title,
    set_quirk_view_title / get_quirk_view_title,
    set_no_device_selected / get_no_device_selected,
    set_quirk_banner_title / get_quirk_banner_title,
    set_quirk_banner_message / get_quirk_banner_message,
    set_quirk_banner_action / get_quirk_banner_action,
    set_welcome_title / get_welcome_title,
    set_welcome_subtitle / get_welcome_subtitle,
    set_welcome_body / get_welcome_body,
    set_detecting / get_detecting,
    set_refresh_devices / get_refresh_devices,
    set_open_quirk_settings / get_open_quirk_settings,
    set_brand / get_brand,
    set_theme_light / get_theme_light,
    set_theme_dark / get_theme_dark,
    set_language / get_language,
    set_scanning / get_scanning,
    set_scan_bluetooth / get_scan_bluetooth,
    set_device_list / get_device_list,
    set_no_devices_title / get_no_devices_title,
    set_no_devices_hint / get_no_devices_hint,
    set_quirk_active_summary / get_quirk_active_summary,
    set_quirk_needs_fix_summary / get_quirk_needs_fix_summary,
    set_badge_ok / get_badge_ok,
    set_badge_needs_fix / get_badge_needs_fix,
    set_prompt_volume / get_prompt_volume,
    set_mute / get_mute,
    set_default_volume / get_default_volume,
    set_auto_off / get_auto_off,
    set_confirm_execute / get_confirm_execute,
    set_cancel / get_cancel,
    set_confirm_high_risk / get_confirm_high_risk,
    set_confirm_badge / get_confirm_badge,
    set_confirm_banner_title / get_confirm_banner_title,
    set_device_status / get_device_status,
    set_serial_number / get_serial_number,
    set_firmware_version / get_firmware_version,
    set_battery_level / get_battery_level,
    set_headset_mac / get_headset_mac,
    set_working / get_working,
    set_refresh_status / get_refresh_status,
    set_sound_settings / get_sound_settings,
    set_onboard_eq_title / get_onboard_eq_title,
    set_onboard_eq_description / get_onboard_eq_description,
    set_onboard_eq_on / get_onboard_eq_on,
    set_onboard_eq_off / get_onboard_eq_off,
    set_sound_prompt_title / get_sound_prompt_title,
    set_sound_prompt_description / get_sound_prompt_description,
    set_music_prompt / get_music_prompt,
    set_game_prompt / get_game_prompt,
    set_general_settings / get_general_settings,
    set_connection_maintenance / get_connection_maintenance,
    set_connection_mode / get_connection_mode,
    set_switch_to_24g / get_switch_to_24g,
    set_switch_to_bluetooth / get_switch_to_bluetooth,
    set_switch_to_usb / get_switch_to_usb,
    set_pairing_24g / get_pairing_24g,
    set_headset_24g_pairing / get_headset_24g_pairing,
    set_pair_together / get_pair_together,
    set_maintenance / get_maintenance,
    set_clear_bt_pairings / get_clear_bt_pairings,
    set_factory_reset / get_factory_reset,
    set_headset_enter_uboot / get_headset_enter_uboot,
    set_status_connected / get_status_connected,
    set_status_needs_quirk / get_status_needs_quirk,
    set_linked_headset / get_linked_headset,
    set_not_connected / get_not_connected,
    set_headset_not_linked_title / get_headset_not_linked_title,
    set_headset_not_linked_message / get_headset_not_linked_message,
    set_headset_connection_mode / get_headset_connection_mode,
    set_dongle_pairing / get_dongle_pairing,
    set_reset_dongle / get_reset_dongle,
    set_dongle_enter_uboot / get_dongle_enter_uboot,
    set_headset_not_connected / get_headset_not_connected,
    set_bt_connecting / get_bt_connecting,
    set_bt_connect_hint / get_bt_connect_hint,
    set_device_name / get_device_name,
    set_device_name_placeholder / get_device_name_placeholder,
    set_save_name / get_save_name,
    set_rename_hint / get_rename_hint,
    set_sound_and_eq / get_sound_and_eq,
    set_sound_mode / get_sound_mode,
    set_music_mode / get_music_mode,
    set_music_mode_description / get_music_mode_description,
    set_game_mode / get_game_mode,
    set_game_mode_description / get_game_mode_description,
    set_eq_preset / get_eq_preset,
    set_eq_pop / get_eq_pop,
    set_eq_pop_description / get_eq_pop_description,
    set_eq_classical / get_eq_classical,
    set_eq_classical_description / get_eq_classical_description,
    set_eq_rock / get_eq_rock,
    set_eq_rock_description / get_eq_rock_description,
    set_eq_custom / get_eq_custom,
    set_eq_custom_description / get_eq_custom_description,
    set_restore_defaults / get_restore_defaults,
    set_re_pair_bluetooth / get_re_pair_bluetooth,
    set_disconnect_bluetooth / get_disconnect_bluetooth,
    set_power_off / get_power_off,
    set_reset_headset / get_reset_headset,
    set_fw_select_title / get_fw_select_title,
    set_fw_target / get_fw_target,
    set_fw_target_headset / get_fw_target_headset,
    set_fw_target_headset_description / get_fw_target_headset_description,
    set_fw_target_dongle / get_fw_target_dongle,
    set_fw_target_dongle_description / get_fw_target_dongle_description,
    set_fw_source / get_fw_source,
    set_fw_bundled / get_fw_bundled,
    set_fw_bundled_headset / get_fw_bundled_headset,
    set_fw_bundled_dongle / get_fw_bundled_dongle,
    set_fw_local / get_fw_local,
    set_fw_local_description / get_fw_local_description,
    set_fw_path_placeholder / get_fw_path_placeholder,
    set_browse / get_browse,
    set_fw_status_title / get_fw_status_title,
    set_fw_size / get_fw_size,
    set_fw_verdict / get_fw_verdict,
    set_fw_update_device / get_fw_update_device,
    set_fw_start_title / get_fw_start_title,
    set_fw_flashing_warning / get_fw_flashing_warning,
    set_fw_before_update / get_fw_before_update,
    set_fw_flash_note / get_fw_flash_note,
    set_fw_start_flash / get_fw_start_flash,
    set_fw_log / get_fw_log,
    set_copy / get_copy,
    set_quirk_status_title / get_quirk_status_title,
    set_quirk_all_ok / get_quirk_all_ok,
    set_quirk_needs_fix / get_quirk_needs_fix,
    set_quirk_headset / get_quirk_headset,
    set_quirk_dongle / get_quirk_dongle,
    set_quirk_active / get_quirk_active,
    set_quirk_inactive / get_quirk_inactive,
    set_quirk_recognition / get_quirk_recognition,
    set_quirk_recognition_ok / get_quirk_recognition_ok,
    set_quirk_restricted / get_quirk_restricted,
    set_quirk_result / get_quirk_result,
    set_quirk_rescan / get_quirk_rescan,
    set_quirk_fix_now / get_quirk_fix_now,
    set_quirk_fix_now_description / get_quirk_fix_now_description,
    set_requires_admin / get_requires_admin,
    set_quirk_persistent_title / get_quirk_persistent_title,
    set_quirk_persistent_description / get_quirk_persistent_description,
    set_quirk_access_title / get_quirk_access_title,
    set_quirk_access_description / get_quirk_access_description,
    set_quirk_udev_title / get_quirk_udev_title,
    set_copy_rule / get_copy_rule,
    set_quirk_param_title / get_quirk_param_title,
    set_quirk_param_description / get_quirk_param_description,
    set_quirk_modprobe_title / get_quirk_modprobe_title,
    set_copy_config / get_copy_config,
    set_quirk_cmdline_title / get_quirk_cmdline_title,
    set_copy_parameter / get_copy_parameter,
    set_fits_here / get_fits_here,
    set_not_applicable_here / get_not_applicable_here,
    set_not_needed_here / get_not_needed_here,
    set_quirk_install / get_quirk_install,
}

/// Catalog keys of every string property of `Texts`.
pub fn keys() -> Vec<String> {
    entries().iter().map(TextEntry::key).collect()
}

/// Prompt volume badge of every level.
fn volume_labels(l: &FluentLanguageLoader) -> Vec<SharedString> {
    (0..=PromptVolume::MAX_LEVEL)
        .map(|level| {
            fl!(
                l,
                "prompt-volume-level",
                level = level,
                max = PromptVolume::MAX_LEVEL
            )
            .into()
        })
        .collect()
}

/// Auto-off chips and badges, in the order of [`OFF_TIMER_MINUTES`].
fn auto_off_options(l: &FluentLanguageLoader) -> Vec<AutoOffOption> {
    OFF_TIMER_MINUTES
        .iter()
        .map(|&minutes| AutoOffOption {
            minutes: i32::from(minutes),
            label: fl!(l, "auto-off-option", minutes = minutes).into(),
            badge: fl!(l, "auto-off-badge", minutes = minutes).into(),
        })
        .collect()
}

/// Entries of the language selector, in [`LanguagePreference::ALL`] order.
pub fn language_options(l: &FluentLanguageLoader) -> Vec<SharedString> {
    LanguagePreference::ALL
        .iter()
        .map(|preference| match preference {
            LanguagePreference::System => fl!(l, "language-system"),
            LanguagePreference::Fixed(crate::i18n::Locale::EnUs) => fl!(l, "language-en-us"),
            LanguagePreference::Fixed(crate::i18n::Locale::ZhCn) => fl!(l, "language-zh-cn"),
        })
        .map(SharedString::from)
        .collect()
}

/// Write every static text of `l` into the window.
pub fn apply(ui: &AppWindow, l: &FluentLanguageLoader) {
    let texts = ui.global::<Texts>();
    for entry in entries() {
        (entry.set)(&texts, l.get(&entry.key()).into());
    }
    texts.set_volume_labels(ModelRc::new(VecModel::from(volume_labels(l))));
    texts.set_auto_off_options(ModelRc::new(VecModel::from(auto_off_options(l))));
}

/// Every text `Texts` currently holds, strings first, then the per-value
/// arrays (tests compare the `.slint` defaults with the catalog through it).
pub fn snapshot(ui: &AppWindow) -> Vec<String> {
    let texts = ui.global::<Texts>();
    let strings = entries()
        .into_iter()
        .map(|entry| (entry.get)(&texts).to_string());
    let volumes: Vec<String> = texts
        .get_volume_labels()
        .iter()
        .map(|label| label.to_string())
        .collect();
    let options: Vec<String> = texts
        .get_auto_off_options()
        .iter()
        .flat_map(|option| {
            [
                option.minutes.to_string(),
                option.label.to_string(),
                option.badge.to_string(),
            ]
        })
        .collect();
    strings.chain(volumes).chain(options).collect()
}
