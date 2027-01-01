//! What `widget_inspect` tells of the project's widgets, to place one.

use std::path::Path;

use serde_json::{json, Value as Json};

use super::nodes::{add_list, MAX_NODES};
use crate::library::{Entry, Library};

/// `path` relative to the project at `root`, with `/`.
fn relative(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    path.to_string_lossy().replace('\\', "/")
}

fn widget(library: &Library, entry: &Entry, path: String) -> Json {
    let mut told = json!({ "id": entry.id.as_str(), "name": entry.name, "path": path });
    let parameters = entry
        .widget
        .parameters
        .iter()
        .map(|p| json!({ "name": p.name, "type": p.class.key(), "default": p.default }));
    add_list(&mut told, "params", parameters);
    add_list(
        &mut told,
        "slots",
        entry.widget.slot_names().into_iter().map(Json::String),
    );
    // Several files have this id, so it cannot be placed.
    if library.claimants(&entry.id).len() > 1 {
        told["ambiguous"] = json!(true);
    }
    told
}

/// The widgets of `library` whose name or path has `filter`, without the first
/// `offset`, up to the limit, and how many there are.
pub(super) fn describe(
    library: &Library,
    scanning: bool,
    filter: Option<&str>,
    offset: usize,
) -> Json {
    let filter = filter.unwrap_or_default().replace('\\', "/").to_lowercase();
    let found: Vec<(&Entry, String)> = library
        .entries()
        .into_iter()
        .map(|entry| (entry, relative(library.root(), &entry.path)))
        .filter(|(entry, path)| {
            entry.name.to_lowercase().contains(&filter) || path.to_lowercase().contains(&filter)
        })
        .collect();
    let total = found.len();
    let listed: Vec<Json> = found
        .into_iter()
        .skip(offset)
        .take(MAX_NODES)
        .map(|(entry, path)| widget(library, entry, path))
        .collect();
    let left = total.saturating_sub(offset.saturating_add(listed.len()));
    let mut told = json!({ "total": total, "widgets": listed });
    if left > 0 {
        told["left_out"] = json!(left);
    }
    if scanning {
        told["scanning"] = json!("the project is still being read; ask again for the whole list");
    }
    told
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::model::{Kind, ValueClass, WidgetAsset};

    #[test]
    fn widgets_are_listed_with_their_parameters_and_slots() {
        let mut card = WidgetAsset::new();
        card.add_parameter("Title", ValueClass::Text);
        let mut slot = card.new_node(Kind::NamedSlot);
        slot.name = "Body".into();
        let root = card.root.id;
        card.add(root, None, slot).unwrap();
        let mut library = Library::empty(PathBuf::from("project"))
            .with_current(Path::new("project/ui/Card.widget"), &card);
        for n in 0..MAX_NODES {
            let path = format!("project/many/W{n:03}.widget");
            library = library.with_current(Path::new(&path), &WidgetAsset::new());
        }

        let all = describe(&library, false, None, 0);
        assert_eq!(all["total"], json!(MAX_NODES + 1));
        assert_eq!(all["widgets"].as_array().unwrap().len(), MAX_NODES);
        assert_eq!(all["left_out"], json!(1));
        let rest = describe(&library, false, None, MAX_NODES);
        assert_eq!(rest["widgets"].as_array().unwrap().len(), 1);
        assert!(rest.get("left_out").is_none());

        let one = describe(&library, false, Some("UI\\card"), 0);
        assert_eq!(one["total"], json!(1));
        let card_told = &one["widgets"][0];
        assert_eq!(card_told["path"], json!("ui/Card.widget"));
        assert_eq!(card_told["params"][0]["name"], json!("Title"));
        assert_eq!(card_told["slots"], json!(["Body"]));
    }
}
