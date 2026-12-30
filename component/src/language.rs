//! The words of a widget in the game's language (`pulsar_localization`).
//!
//! The retained tree holds the translated words, so an unchanged widget looks
//! nothing up. A parameter's text is translated as it is written into the
//! tree; what a script reads back is the text it set.

use std::borrow::Cow;

use pulsar_localization::Language;
use serde_json::Value as Json;
use widget_asset::model::schema::Kind;
use widget_asset::resolve::ResolvedNode;

/// The property of `kind` that holds words the player reads. What a player
/// types (`TextInput`'s `text`) is theirs and never looked up.
fn words_of(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Text => Some("text"),
        Kind::CheckBox => Some("label"),
        Kind::TextInput => Some("hint"),
        Kind::ComboBox => Some("options"),
        _ => None,
    }
}

/// `text` as `kind` shows it in `language`; `None` when that is `text`.
fn translated(kind: Kind, text: &str, language: &Language) -> Option<String> {
    if kind != Kind::ComboBox {
        return language.find(text).map(str::to_owned);
    }
    // Each line is an option of its own, chosen by its number: an option
    // stays one line.
    if !text.lines().any(|option| language.find(option).is_some()) {
        return None;
    }
    let options: Vec<String> = text
        .lines()
        .map(|option| language.translate(option).replace('\n', " "))
        .collect();
    Some(options.join("\n"))
}

/// Put the words under `node` into `language`.
pub(crate) fn translate_tree(node: &mut ResolvedNode, language: &Language) {
    if language.is_empty() {
        return;
    }
    if let Some(prop) = words_of(node.kind)
        && node.view().bool("localize")
        && let Some(words) = translated(node.kind, &node.view().text(prop), language)
    {
        node.props.0.insert(prop.to_owned(), Json::String(words));
    }
    for child in &mut node.children {
        translate_tree(child, language);
    }
}

/// `value` as `prop` of `node` shows it in `language`.
pub(crate) fn shown<'a>(
    node: &ResolvedNode,
    prop: &str,
    value: &'a Json,
    language: &Language,
) -> Cow<'a, Json> {
    if language.is_empty() || words_of(node.kind) != Some(prop) || !node.view().bool("localize") {
        return Cow::Borrowed(value);
    }
    match value
        .as_str()
        .and_then(|text| translated(node.kind, text, language))
    {
        Some(words) => Cow::Owned(Json::String(words)),
        None => Cow::Borrowed(value),
    }
}
