//! Which font draws a letter the text's own font lacks.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use cosmic_text::{fontdb, Fallback, FontSystem, Weight};
use pulsar_localization::Font;

use crate::{MONO, SANS};

/// The families to ask, in order, whatever the script: a font that lacks a
/// letter is passed over.
struct Order(Vec<&'static str>);

impl Fallback for Order {
    fn common_fallback(&self) -> &[&'static str] {
        &self.0
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        &[]
    }

    fn script_fallback(&self, _: unicode_script::Script, _: &str) -> &[&'static str] {
        &[]
    }
}

/// The font system of `db`, which asks `order` and then the built-in fonts for
/// what a font lacks.
pub(crate) fn system(db: fontdb::Database, mut order: Vec<&'static str>) -> FontSystem {
    order.extend([SANS, MONO]);
    // The locale would only choose among a system's fonts.
    FontSystem::new_with_locale_and_db_and_fallback("en-US".into(), db, Order(order))
}

pub(crate) fn empty() -> FontSystem {
    system(fontdb::Database::new(), Vec::new())
}

/// `name` for as long as the process: the fallback list holds names so. Each
/// family is kept once.
fn keep(name: &str) -> &'static str {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut names = NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(kept) = names.get(name) {
        return kept;
    }
    let kept: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(kept);
    kept
}

/// Load `font` into `db` and return its family; one that cannot be used is
/// reported.
pub(crate) fn load(db: &mut fontdb::Database, font: &Font) -> Option<&'static str> {
    let data = match font.read() {
        Ok(data) => data,
        Err(error) => {
            tracing::error!("{error}; its letters are missing");
            return None;
        }
    };
    let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
    let family = ids
        .first()
        .and_then(|id| Some(db.face(*id)?.families.first()?.0.clone()));
    if family.is_none() {
        tracing::error!(
            "{} is not a font this engine reads; its letters are missing",
            font.name()
        );
    }
    family.as_deref().map(keep)
}

/// Give each of `families` a regular and a bold face. A fallback is only asked
/// for the weight of the text, so a family with one weight draws both with it.
pub(crate) fn complete_weights<'a>(
    db: &mut fontdb::Database,
    families: impl Iterator<Item = &'a &'static str>,
) {
    for family in families {
        let faces: Vec<fontdb::FaceInfo> = db
            .faces()
            .filter(|face| face.families.iter().any(|(name, _)| name == family))
            .cloned()
            .collect();
        for weight in [Weight::NORMAL, Weight::BOLD] {
            let nearest = faces
                .iter()
                .min_by_key(|face| face.weight.0.abs_diff(weight.0));
            if let Some(face) = nearest.filter(|face| face.weight != weight) {
                db.push_face_info(fontdb::FaceInfo {
                    weight,
                    ..face.clone()
                });
            }
        }
    }
}
