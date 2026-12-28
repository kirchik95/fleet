use fleet_core::{Language, ThemePreference};
use objc2_foundation::{NSString, NSUserDefaults};

const KEY_LANGUAGE: &str = "fleet.next.language";
const KEY_THEME: &str = "fleet.next.theme";
const KEY_JOB_NOTIFICATIONS: &str = "fleet.next.jobNotifications";
const KEY_RECOVERY_NOTIFICATIONS: &str = "fleet.next.recoveryNotifications";

fn string(key: &str) -> Option<String> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(key))
        .map(|s| s.to_string())
}

fn save_string(key: &str, value: &str) {
    let value = NSString::from_str(value);
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str(key));
    }
}

pub fn job_notifications_enabled() -> bool {
    // boolForKey returns false for a missing preference, including upgrades.
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(KEY_JOB_NOTIFICATIONS))
}

pub fn save_job_notifications(enabled: bool) {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(enabled, &NSString::from_str(KEY_JOB_NOTIFICATIONS));
}

pub fn recovery_notifications_enabled() -> bool {
    // Upgrades never inherit the preference for job results.
    NSUserDefaults::standardUserDefaults()
        .boolForKey(&NSString::from_str(KEY_RECOVERY_NOTIFICATIONS))
}

pub fn save_recovery_notifications(enabled: bool) {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(enabled, &NSString::from_str(KEY_RECOVERY_NOTIFICATIONS));
}

pub fn load_language() -> Language {
    if let Some(saved) = string(KEY_LANGUAGE)
        && let Some(lang) = Language::from_code(&saved)
    {
        return lang;
    }

    let apple_key = NSString::from_str("AppleLanguages");
    if let Some(langs) = NSUserDefaults::standardUserDefaults().stringArrayForKey(&apple_key)
        && let Some(first) = langs.firstObject()
        && let Some(lang) = Language::from_code(&first.to_string())
    {
        return lang;
    }

    if let Ok(env_lang) = std::env::var("LANG")
        && let Some(lang) = Language::from_code(&env_lang)
    {
        return lang;
    }
    Language::En
}

pub fn save_language(lang: Language) {
    save_string(KEY_LANGUAGE, lang.code());
}

pub fn load_theme_preference() -> ThemePreference {
    match string(KEY_THEME).as_deref() {
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

pub fn save_theme_preference(pref: ThemePreference) {
    let raw = match pref {
        ThemePreference::System => "system",
        ThemePreference::Light => "light",
        ThemePreference::Dark => "dark",
    };
    save_string(KEY_THEME, raw);
}

const DISABLE_UPDATE_CHECKS: &str = "fleet.next.disableUpdateChecks";
pub fn check_for_updates() -> bool {
    !NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(DISABLE_UPDATE_CHECKS))
}
pub fn save_update_checks(enabled: bool) {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(!enabled, &NSString::from_str(DISABLE_UPDATE_CHECKS));
}

const BACKGROUND_SCOPE: &str = "fleet.next.backgroundInstallScope";
pub fn background_scope() -> String {
    string(BACKGROUND_SCOPE).unwrap_or_default()
}

pub fn save_background_scope(scope: &str) {
    save_string(BACKGROUND_SCOPE, scope);
}

// JSON map of local machine names to icon IDs. This is separate from the shared SSH catalog.
const MACHINE_ICONS: &str = "fleet.next.machineIcons";

pub fn machine_icons() -> String {
    string(MACHINE_ICONS).unwrap_or_default()
}

pub fn save_machine_icons(json: &str) {
    save_string(MACHINE_ICONS, json);
}
