//! Text in the scripts the built-in fonts lack, from the fonts of a game's
//! languages.

use std::path::Path;
use std::sync::OnceLock;

use engine_fs::virtual_fs;
use pulsar_localization::{Files, Font};
use widget_asset::layout::TextRequest;
use widget_text::{ShapedText, TextSystem};

/// The fonts of a game that has every language this plugin has a font for.
fn fonts() -> Vec<Font> {
    static PROJECT: OnceLock<tempfile::TempDir> = OnceLock::new();
    let project = PROJECT.get_or_init(|| {
        let project = tempfile::tempdir().expect("a temp dir");
        let to = project.path().join("localization/fonts");
        virtual_fs::create_dir_all(&to).expect("folder");
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts");
        for file in virtual_fs::list_dir(&from).expect("the plugin's fonts") {
            virtual_fs::copy(&from.join(&file.name), &to.join(&file.name)).expect("copied");
        }
        project
    });
    Files::of(project.path()).fonts("en")
}

fn text(language: &str) -> TextSystem {
    let text = TextSystem::new();
    text.use_fonts(&fonts(), language);
    text
}

fn request(text: &str, weight: &str) -> TextRequest {
    TextRequest {
        text: text.into(),
        size: 32.0,
        weight: weight.into(),
        italic: false,
        wrap_width: None,
        line_height: 1.25,
        font: "sans".into(),
        spacing: 0.0,
    }
}

fn is_whole(shaped: &ShapedText) -> bool {
    !shaped.glyphs.is_empty() && shaped.glyphs.iter().all(|glyph| glyph.glyph != 0)
}

const SAMPLES: [(&str, &str); 9] = [
    ("ja", "ゲームを始める 設定"),
    ("ko", "게임 시작 설정"),
    ("zh-Hans", "开始游戏 设置"),
    ("zh-Hant", "開始遊戲 設定"),
    ("ar", "ابدأ اللعبة"),
    ("fa", "شروع بازی، گزینه‌ها"),
    ("hi", "खेल शुरू करें"),
    ("th", "เริ่มเกม"),
    ("he", "התחל משחק"),
];

#[test]
fn every_script_has_its_letters_in_each_weight_and_family() {
    let built_in = TextSystem::new();
    let all = text("en");
    for (language, sample) in SAMPLES {
        assert!(!is_whole(&built_in.shape(&request(sample, "regular"))));
        all.use_fonts(&fonts(), language);
        for weight in ["regular", "bold"] {
            let shaped = all.shape(&request(sample, weight));
            assert!(is_whole(&shaped), "{language} {weight}");
            let mut mono = request(sample, weight);
            mono.font = "mono".into();
            assert!(is_whole(&all.shape(&mono)), "{language} mono {weight}");
        }
    }
    // A list of languages, each in its own letters.
    all.use_fonts(&fonts(), "en");
    for (language, sample) in SAMPLES {
        assert!(is_whole(&all.shape(&request(sample, "bold"))), "{language}");
    }
    let mixed = all.shape(&request("Level 3: 開始, ابدأ!", "bold"));
    assert!(is_whole(&mixed));
}

/// 直 is one character that Japanese and Chinese draw differently.
#[test]
fn shared_characters_are_drawn_as_the_language_shown_writes_them() {
    let system = text("ja");
    let font = |system: &TextSystem, weight| system.shape(&request("直", weight)).glyphs[0].font;
    let japanese = font(&system, "regular");
    let bold = font(&system, "bold");
    system.use_fonts(&fonts(), "zh-CN");
    let chinese = font(&system, "regular");
    assert_ne!(japanese, chinese);
    assert_ne!(bold, font(&system, "bold"), "in bold text too");
    system.use_fonts(&fonts(), "ja");
    assert_eq!(font(&system, "regular"), japanese, "fonts are loaded once");
}

/// Arabic letters join: a letter's shape depends on its neighbours. Hindi vowel
/// signs move: the sign after क in कि is drawn before it.
#[test]
fn arabic_joins_and_hindi_signs_are_put_in_place() {
    let system = text("ar");
    let alone = system.shape(&request("ع", "regular"));
    let joined = system.shape(&request("ععع", "regular"));
    let shapes: Vec<u16> = joined.glyphs.iter().map(|glyph| glyph.glyph).collect();
    assert_eq!(shapes.len(), 3);
    assert!(shapes[0] != shapes[1] && shapes[1] != shapes[2]);
    assert!(!shapes.contains(&alone.glyphs[0].glyph), "{shapes:?}");

    let consonant = system.shape(&request("क", "regular")).glyphs[0].glyph;
    let syllable = system.shape(&request("कि", "regular"));
    let at = |glyph: u16| {
        let found = syllable.glyphs.iter().find(|g| g.glyph == glyph);
        found.expect("the consonant").x
    };
    assert!(at(consonant) > 0.0, "the sign is before it");
}

/// Boxes place each line by its width from the box's start, whichever way it
/// reads.
#[test]
fn right_to_left_lines_start_where_their_box_does() {
    let system = text("ar");
    let mut wrapped = request("ابدأ اللعبة الجديدة الآن من البداية", "regular");
    let single = system.shape(&wrapped);
    wrapped.wrap_width = Some(single.size.x * 0.6);
    for shaped in [single, system.shape(&wrapped)] {
        for line in 0..shaped.line_widths.len() as u32 {
            let start = shaped
                .glyphs
                .iter()
                .filter(|glyph| glyph.line == line)
                .map(|glyph| glyph.x)
                .fold(f32::INFINITY, f32::min);
            assert!((-1.0..2.0).contains(&start), "line {line} at {start}");
        }
    }
}

/// Numbers read left to right within a right-to-left line, also where they
/// start it, on one line or wrapped.
#[test]
fn a_number_that_starts_a_right_to_left_line_is_drawn() {
    let system = text("ar");
    for (line, letters) in [("3 قوارب", 7), ("٣ قوارب", 7), ("12 קבצים", 8)] {
        let mut asked = request(line, "regular");
        let single = system.shape(&asked);
        assert_eq!(single.glyphs.len(), letters, "{line}");
        asked.wrap_width = Some(1000.0);
        assert_eq!(system.shape(&asked).size.x, single.size.x, "{line}");
    }
}

#[test]
fn both_forms_of_glyph_image_are_made() {
    let system = text("ja");
    for (language, sample) in SAMPLES {
        let shaped = system.shape(&request(sample, "regular"));
        for glyph in &shaped.glyphs {
            let raster = system.raster_glyph(&shaped, glyph, [0.0, 0.0], 0.5);
            let field = system.field_glyph(&shaped, glyph, [0.0, 0.0], 2.0);
            assert_eq!(raster.is_some(), field.is_some(), "{language}");
        }
    }
}
