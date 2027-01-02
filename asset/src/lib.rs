//! The `.widget` asset and everything about it that needs no UI toolkit, so
//! the widget editor and a game's runtime widgets share one implementation.
//!
//! | Module | What |
//! |--------|------|
//! | [`model`] | ids, the property schema, nodes, animations, the asset file, editing operations, validation |
//! | [`library`] | the project's widgets by id: scanning, lookup, conflicts, usage |
//! | [`resolve`] | expanding instances and parameters into the tree that is drawn |
//! | [`layout`] | measure and arrange |
//! | [`display`] | the drawing commands, and hit testing |
//! | [`controls`] | the widgets that hold a value the player changes, and where their parts are drawn |
//! | [`arc`] | where a ring progress's track and fill are |
//! | [`parts`] | letters, words, lines and children that an animation moves one after another |
//! | [`path`] | vector paths: reading them, their line, and what follows it |

pub mod arc;
pub mod controls;
pub mod display;
pub mod layout;
pub mod library;
pub mod model;
pub mod parts;
pub mod path;
pub mod resolve;

#[cfg(test)]
mod damaged_tests;
