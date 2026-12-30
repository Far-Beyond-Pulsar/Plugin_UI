//! The fonts of the scripts the built-in fonts lack, in `fonts/`: IBM Plex
//! Sans for each, under the OFL 1.1 (`fonts/OFL.txt`; each file names its
//! licence itself), unchanged. Only the editor holds them all. A game has those
//! of its languages, which packaging copies (`pulsar_localization::fonts`).
//!
//! Chinese, Japanese and Korean have one weight, for their size.

use pulsar_localization::LanguageFont;

const ARABIC: &[&str] = &["ar", "fa", "ur", "ps", "ug", "sd", "ckb"];
const DEVANAGARI: &[&str] = &["hi", "mr", "ne", "sa", "bho", "kok", "mai"];
const HEBREW: &[&str] = &["he", "yi"];

type File = (&'static str, &'static [&'static str], &'static [u8]);

macro_rules! file {
    ($name:literal, $languages:expr) => {
        (
            $name,
            $languages,
            include_bytes!(concat!("../fonts/", $name)),
        )
    };
}

const FILES: [File; 12] = [
    file!("ar.ttf", ARABIC),
    file!("ar.bold.ttf", ARABIC),
    file!("he.ttf", HEBREW),
    file!("he.bold.ttf", HEBREW),
    file!("hi.ttf", DEVANAGARI),
    file!("hi.bold.ttf", DEVANAGARI),
    file!("ja.ttf", &["ja"]),
    file!("ko.ttf", &["ko"]),
    file!("th.ttf", &["th"]),
    file!("th.bold.ttf", &["th"]),
    file!("zh-Hans.ttf", &["zh-Hans"]),
    file!("zh-Hant.ttf", &["zh-Hant", "yue"]),
];

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    for (file, languages, bytes) in FILES {
        p.add(LanguageFont {
            origin: p.origin(),
            file,
            languages,
            bytes,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project without a folder of its own gets the font of the language it
    /// is written in from here.
    #[test]
    fn each_language_gets_its_fonts() {
        let files = pulsar_localization::Files::default();
        let fonts = |language: &str| -> Vec<String> {
            let fonts = files.fonts(language);
            fonts.iter().map(|font| font.name().to_owned()).collect()
        };
        assert!(fonts("en").is_empty());
        assert_eq!(fonts("fa-IR"), ["ar.bold.ttf", "ar.ttf"]);
        assert_eq!(fonts("zh-TW"), ["zh-Hant.ttf"]);
        assert_eq!(fonts("zh"), ["zh-Hans.ttf"]);
        for (file, languages, _) in FILES {
            let code = file.split('.').next().unwrap_or_default();
            assert_eq!(languages[0], code, "{file} is named by its first language");
        }
    }
}
