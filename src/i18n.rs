//! App-owned UI strings. Channel metadata, chat and user input stay untouched.
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    OnceLock,
};

pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    pub english: &'static str,
    json: &'static str,
    catalog: OnceLock<HashMap<String, String>>,
}

macro_rules! language {
    ($code:literal, $name:literal, $english:literal, $json:expr) => {
        Language {
            code: $code,
            name: $name,
            english: $english,
            json: $json,
            catalog: OnceLock::new(),
        }
    };
    ($code:literal, $name:literal, $english:literal) => {
        language!(
            $code,
            $name,
            $english,
            include_str!(concat!("../assets/locales/", $code, ".json"))
        )
    };
}

pub static LANGUAGES: [Language; 30] = [
    language!("ru", "Русский", "Russian", "{}"),
    language!("ar", "العربية", "Arabic"),
    language!("bg", "Български", "Bulgarian"),
    language!("cs", "Čeština", "Czech"),
    language!("da", "Dansk", "Danish"),
    language!("de", "Deutsch", "German"),
    language!("el", "Ελληνικά", "Greek"),
    language!("en", "English", "English"),
    language!("es", "Español (España)", "Spanish (Spain)"),
    language!(
        "es-MX",
        "Español (Latinoamérica)",
        "Spanish (Latin America)"
    ),
    language!("fi", "Suomi", "Finnish"),
    language!("fr", "Français", "French"),
    language!("hu", "Magyar", "Hungarian"),
    language!("it", "Italiano", "Italian"),
    language!("ja", "日本語", "Japanese"),
    language!("ko", "한국어", "Korean"),
    language!("nl", "Nederlands", "Dutch"),
    language!("no", "Norsk", "Norwegian"),
    language!("pl", "Polski", "Polish"),
    language!("pt", "Português (Portugal)", "Portuguese (Portugal)"),
    language!("pt-BR", "Português (Brasil)", "Portuguese (Brazil)"),
    language!("ro", "Română", "Romanian"),
    language!("sk", "Slovenčina", "Slovak"),
    language!("sv", "Svenska", "Swedish"),
    language!("th", "ไทย", "Thai"),
    language!("tr", "Türkçe", "Turkish"),
    language!("uk", "Українська", "Ukrainian"),
    language!("vi", "Tiếng Việt", "Vietnamese"),
    language!("zh-CN", "简体中文", "Chinese (Simplified)"),
    language!("zh-TW", "繁體中文", "Chinese (Traditional)"),
];

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static ARABIC_UI: OnceLock<HashMap<String, String>> = OnceLock::new();

impl Language {
    pub(crate) fn catalog(&self) -> &HashMap<String, String> {
        self.catalog
            .get_or_init(|| serde_json::from_str(self.json).expect("valid embedded locale"))
    }

    pub fn lookup<'a>(&'a self, key: &'a str) -> &'a str {
        // Lifetime is tied to both the catalog and the untranslated source.
        self.catalog().get(key).map_or(key, String::as_str)
    }
}

pub fn active() -> &'static Language {
    &LANGUAGES[ACTIVE.load(Ordering::Relaxed)]
}

pub fn decimal(value: f64) -> String {
    let separator = match active().code {
        "en" | "ja" | "ko" | "zh-CN" | "zh-TW" | "th" | "es-MX" => ".",
        "ar" => "٫",
        _ => ",",
    };
    format!("{value:.1}").replace('.', separator)
}

pub fn grouping_separator() -> char {
    match active().code {
        "en" | "es-MX" | "ja" | "ko" | "th" | "zh-CN" | "zh-TW" => ',',
        "ar" => '٬',
        "da" | "de" | "el" | "es" | "it" | "nl" | "pt-BR" | "ro" | "tr" | "vi" => '.',
        "fr" => '\u{202f}',
        _ => '\u{a0}',
    }
}

pub fn short_date(date: time::Date) -> String {
    use windows_sys::Win32::{
        Foundation::SYSTEMTIME,
        Globalization::{GetDateFormatEx, DATE_SHORTDATE},
    };
    let tag = match active().code {
        "ar" => "ar-EG",
        "no" => "nb-NO",
        "pt" => "pt-PT",
        "es" => "es-ES",
        other => other,
    };
    let locale: Vec<u16> = tag.encode_utf16().chain(Some(0)).collect();
    let local = SYSTEMTIME {
        wYear: date.year() as u16,
        wMonth: u8::from(date.month()).into(),
        wDay: date.day().into(),
        wDayOfWeek: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut result = [0u16; 96];
    let length = unsafe {
        GetDateFormatEx(
            locale.as_ptr(),
            DATE_SHORTDATE,
            &local,
            std::ptr::null(),
            result.as_mut_ptr(),
            result.len() as i32,
            std::ptr::null(),
        )
    };
    if length > 1 {
        String::from_utf16_lossy(&result[..length as usize - 1])
    } else {
        date.to_string()
    }
}

fn language_for(tag: &str) -> Option<usize> {
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let primary = tag.split('-').next()?;
    let code = match primary {
        "zh" if tag.split('-').any(|subtag| subtag == "hans") => "zh-CN",
        "zh" if tag.contains("hant")
            || tag.ends_with("-tw")
            || tag.ends_with("-hk")
            || tag.ends_with("-mo") =>
        {
            "zh-TW"
        }
        "zh" => "zh-CN",
        "es" if tag != "es" && tag != "es-es" => "es-MX",
        "pt" if tag == "pt-br" => "pt-BR",
        "nb" | "nn" => "no",
        other => other,
    };
    LANGUAGES.iter().position(|lang| lang.code == code)
}

fn windows_language() -> String {
    use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut buf = [0u16; 85];
    let size = unsafe {
        LCIDToLocaleName(
            u32::from(GetUserDefaultUILanguage()),
            buf.as_mut_ptr(),
            buf.len() as i32,
            0,
        )
    };
    String::from_utf16_lossy(&buf[..size.saturating_sub(1).max(0) as usize])
}

pub fn select(preference: Option<&str>) {
    let index = preference
        .and_then(language_for)
        .or_else(|| language_for(&windows_language()))
        .unwrap_or_else(|| language_for("en").unwrap());
    ACTIVE.store(index, Ordering::Relaxed);
}

pub fn visual_arabic(logical: &str) -> String {
    let shaped = arabic_reshaper::arabic_reshape(logical);
    let bidi = unicode_bidi::BidiInfo::new(&shaped, Some(unicode_bidi::Level::rtl()));
    bidi.paragraphs
        .iter()
        .map(|p| bidi.reorder_line(p, p.range.clone()))
        .collect()
}

pub fn text(key: &str) -> &str {
    let lang = active();
    if lang.code == "ar" {
        return ARABIC_UI
            .get_or_init(|| {
                lang.catalog()
                    .iter()
                    .map(|(key, value)| (key.clone(), visual_arabic(value)))
                    .collect()
            })
            .get(key)
            .map_or(key, String::as_str);
    }
    lang.lookup(key)
}

pub fn format(key: &str, values: &[String]) -> String {
    let lang = active();
    let out = interpolate(lang.lookup(key), values);
    if lang.code == "ar" {
        visual_arabic(&out)
    } else {
        out
    }
}

fn interpolate(mut remaining: &str, values: &[String]) -> String {
    let mut out = String::with_capacity(remaining.len());
    while let Some((prefix, tail)) = remaining.split_once('{') {
        out.push_str(prefix);
        if let Some((index, rest)) = tail.split_once('}') {
            if let Some(value) = index.parse::<usize>().ok().and_then(|i| values.get(i)) {
                out.push_str(value);
                remaining = rest;
                continue;
            }
        }
        out.push('{');
        remaining = tail;
    }
    out.push_str(remaining);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translated_argument_order_preserves_user_text_verbatim() {
        assert_eq!(
            interpolate("{1}: {0}", &["channel {1}".into(), "live".into()]),
            "live: channel {1}"
        );
    }

    #[test]
    fn windows_and_twitch_tags_resolve_to_the_supported_region() {
        for (os, code) in [
            ("pt-BR", "pt-BR"),
            ("es-AR", "es-MX"),
            ("es-ES", "es"),
            ("zh-Hant-HK", "zh-TW"),
            ("zh-Hans", "zh-CN"),
            ("zh-Hans-TW", "zh-CN"),
            ("nb-NO", "no"),
            ("en-GB", "en"),
        ] {
            assert_eq!(LANGUAGES[language_for(os).unwrap()].code, code);
        }
        assert!(language_for("zz").is_none());
    }

    #[test]
    fn store_manifest_declares_each_interface_language_once() {
        let manifest = include_str!("../packaging/store/AppxManifest.xml");
        let mut declared: Vec<_> = manifest
            .split("<Resource Language=\"")
            .skip(1)
            .map(|row| {
                language_for(row.split('"').next().unwrap()).expect("supported Store language")
            })
            .collect();
        declared.sort_unstable();
        assert_eq!(declared, (0..LANGUAGES.len()).collect::<Vec<_>>());
    }

    #[test]
    fn each_language_has_the_complete_english_key_set_and_format_arguments() {
        fn slots(text: &str) -> Vec<usize> {
            let mut result: Vec<_> = text
                .split('{')
                .skip(1)
                .filter_map(|s| s.split_once('}'))
                .filter_map(|(n, _)| n.parse().ok())
                .collect();
            result.sort_unstable();
            result
        }
        let english = LANGUAGES[language_for("en").unwrap()].catalog();
        for lang in LANGUAGES.iter().filter(|l| l.code != "ru") {
            let messages = lang.catalog();
            assert_eq!(messages.len(), english.len(), "{}", lang.code);
            for key in english.keys() {
                let translated = &messages[key];
                assert!(!translated.trim().is_empty(), "{}: {key}", lang.code);
                assert_eq!(slots(key), slots(translated), "{}: {key}", lang.code);
            }
        }
    }
}
