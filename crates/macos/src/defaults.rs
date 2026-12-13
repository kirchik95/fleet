use fleet_core::{Language, ThemePreference};
use objc2_foundation::{NSString, NSUserDefaults};

const KEY_LANGUAGE: &str = "fleet.next.language";
const KEY_THEME: &str = "fleet.next.theme";
const KEY_JOB_NOTIFICATIONS: &str = "fleet.next.jobNotifications";

pub fn job_notifications_enabled() -> bool {
    // boolForKey returns false for a missing preference, including upgrades.
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(KEY_JOB_NOTIFICATIONS))
}

pub fn save_job_notifications(enabled: bool) {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(enabled, &NSString::from_str(KEY_JOB_NOTIFICATIONS));
}

pub fn load_language() -> Language {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(KEY_LANGUAGE);
    if let Some(saved) = defaults.stringForKey(&key)
        && let Some(lang) = Language::from_code(&saved.to_string())
    {
        return lang;
    }

    // Fall back to macOS preferred AppleLanguages
    let apple_key = NSString::from_str("AppleLanguages");
    if let Some(langs) = defaults.stringArrayForKey(&apple_key)
        && let Some(first) = langs.firstObject()
        && let Some(lang) = Language::from_code(&first.to_string())
    {
        return lang;
    }

    // Fallback to LANG env
    if let Ok(env_lang) = std::env::var("LANG")
        && let Some(lang) = Language::from_code(&env_lang)
    {
        return lang;
    }
    Language::En
}

pub fn save_language(lang: Language) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(KEY_LANGUAGE);
    let val = NSString::from_str(lang.code());
    unsafe {
        defaults.setObject_forKey(Some(&val), &key);
    }
}

pub fn load_theme_preference() -> ThemePreference {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(KEY_THEME);
    match defaults
        .stringForKey(&key)
        .map(|s| s.to_string())
        .as_deref()
    {
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

pub fn save_theme_preference(pref: ThemePreference) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(KEY_THEME);
    let raw = match pref {
        ThemePreference::System => "system",
        ThemePreference::Light => "light",
        ThemePreference::Dark => "dark",
    };
    let val = NSString::from_str(raw);
    unsafe {
        defaults.setObject_forKey(Some(&val), &key);
    }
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
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(BACKGROUND_SCOPE))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

pub fn save_background_scope(scope: &str) {
    let value = NSString::from_str(scope);
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str(BACKGROUND_SCOPE));
    }
}

// JSON map of local machine names to icon IDs. This is separate from the shared SSH catalog.
const MACHINE_ICONS: &str = "fleet.next.machineIcons";

pub fn machine_icons() -> String {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(MACHINE_ICONS))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

pub fn save_machine_icons(json: &str) {
    let value = NSString::from_str(json);
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&value), &NSString::from_str(MACHINE_ICONS));
    }
}
