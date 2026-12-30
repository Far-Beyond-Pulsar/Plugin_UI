//! The project's screen scaling (`project.ui`): how a screen widget's design
//! size is fitted to the output, and a scale over all of them. A component's
//! own screen scale multiplies it.
//!
//! Over that come the player's own sizes ([`PlayerSizes`]), one for the
//! interface and one for subtitles: the `accessibility` settings, which a
//! game's options menu chooses and saves like its graphics options.

#[cfg(feature = "gpu")]
use helio::helio_settings::{Applies, Group, Kind, Setting, Value};

use engine_state::settings::{
    ConfigManager, ConfigValue, DropdownOption, FieldType, NS_PROJECT, NamespaceSchema,
    SchemaEntry, Validator,
};
use widget_asset::model::Vec2;

/// The project settings owner.
pub const OWNER: &str = "ui";

/// Which side of the design size is fitted to the output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScaleRule {
    /// The design height fits the output's height: wider outputs show more at
    /// the sides.
    #[default]
    FitHeight,
    /// The design width fits the output's width.
    FitWidth,
    /// The whole design fits: the smaller of the two.
    FitInside,
    /// One design unit is one pixel at any output size.
    Pixels,
}

impl ScaleRule {
    const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::FitHeight, "fit_height", "Fit design height"),
        (Self::FitWidth, "fit_width", "Fit design width"),
        (Self::FitInside, "fit_inside", "Fit whole design"),
        (Self::Pixels, "pixels", "Constant pixel size"),
    ];
}

/// How screen widgets are scaled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenScaling {
    pub rule: ScaleRule,
    /// Over every screen widget.
    pub scale: f32,
}

impl Default for ScreenScaling {
    fn default() -> Self {
        Self {
            rule: ScaleRule::FitHeight,
            scale: 1.0,
        }
    }
}

impl ScreenScaling {
    /// Output pixels to a design unit for a widget of `design` size on an
    /// output of `output` pixels.
    pub fn pixels_per_unit(&self, design: Vec2, output: [u32; 2]) -> f32 {
        let width = output[0] as f32 / design.x.max(1.0);
        let height = output[1] as f32 / design.y.max(1.0);
        self.scale
            * match self.rule {
                ScaleRule::FitHeight => height,
                ScaleRule::FitWidth => width,
                ScaleRule::FitInside => width.min(height),
                ScaleRule::Pixels => 1.0,
            }
    }

    /// The `project.ui` values in `config`, the default for any that is
    /// missing or of another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
        Self {
            rule: get("scale_rule")
                .and_then(|v| {
                    let text = v.as_str().ok()?.to_owned();
                    ScaleRule::ALL
                        .iter()
                        .find(|(_, value, _)| *value == text)
                        .map(|(rule, _, _)| *rule)
                })
                .unwrap_or(defaults.rule),
            scale: get("scale")
                .and_then(|v| v.as_float().ok())
                .map_or(defaults.scale, |v| v.clamp(0.25, 4.0) as f32),
        }
    }
}

/// The owner of the player's sizes.
pub const PLAYER_OWNER: &str = "accessibility";

const INTERFACE: &str = "interface_scale";
const SUBTITLES: &str = "subtitle_scale";
const SMALLEST: f64 = 0.75;
const LARGEST_INTERFACE: f64 = 1.5;
const LARGEST_SUBTITLES: f64 = 2.0;

/// What the player chose to make larger or smaller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerSizes {
    /// Over every screen widget: its text and everything with it.
    pub interface: f32,
    /// Over the subtitle.
    pub subtitles: f32,
}

impl Default for PlayerSizes {
    fn default() -> Self {
        Self {
            interface: 1.0,
            subtitles: 1.0,
        }
    }
}

impl PlayerSizes {
    /// The `accessibility` values in `config`, 1 for any that is missing or of
    /// another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let get = |key: &str, largest: f64| {
            config
                .get(NS_PROJECT, PLAYER_OWNER, key)
                .ok()
                .and_then(|v| v.as_float().ok())
                .map_or(1.0, |v| v.clamp(SMALLEST, largest) as f32)
        };
        Self {
            interface: get(INTERFACE, LARGEST_INTERFACE),
            subtitles: get(SUBTITLES, LARGEST_SUBTITLES),
        }
    }
}

/// A size the player chooses, applied from the next frame.
#[cfg(feature = "gpu")]
const fn size(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    max: f64,
) -> Setting {
    Setting {
        key,
        label,
        description,
        page: "Text Size",
        kind: Kind::Number {
            min: SMALLEST,
            max,
            step: 0.05,
        },
        default: Value::Number(1.0),
        applies: Applies::Live,
        advanced: false,
        unit: None,
        enabled_when: None,
        follows: None,
        was: None,
    }
}

/// The settings group of [`PlayerSizes`]: in the project's settings (what a
/// game starts with) and among the ones a player can choose
/// (`accessibility.interface_scale` with the graphics script nodes).
#[cfg(feature = "gpu")]
pub static ACCESSIBILITY: Group = Group {
    key: PLAYER_OWNER,
    title: "Accessibility",
    description: "What a player can change to see the game's interface better",
    settings: &[
        size(
            INTERFACE,
            "Interface Size",
            "A scale over every screen widget, text and controls together",
            LARGEST_INTERFACE,
        ),
        size(
            SUBTITLES,
            "Subtitle Size",
            "A scale over the subtitle",
            LARGEST_SUBTITLES,
        ),
    ],
};

/// Register the `project.ui` settings.
pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Game UI", "How screen widgets are shown")
        .setting(
            "scale_rule",
            SchemaEntry::new(
                "How a screen widget's design size is fitted to the window",
                "fit_height",
            )
            .label("Screen Scaling")
            .page("Screen")
            .field_type(FieldType::Dropdown {
                options: ScaleRule::ALL
                    .iter()
                    .map(|(_, value, label)| DropdownOption::new(*label, *value))
                    .collect(),
            })
            .validator(Validator::string_one_of(
                ScaleRule::ALL.iter().map(|(_, value, _)| *value),
            )),
        )
        .setting(
            "scale",
            SchemaEntry::new(
                "A scale over every screen widget, on top of the fit and each component's own",
                ConfigValue::Float(1.0),
            )
            .label("UI Scale")
            .page("Screen")
            .field_type(FieldType::Slider {
                min: 0.25,
                max: 4.0,
                step: 0.05,
            })
            .validator(Validator::float_range(0.25, 4.0)),
        );
    let _ = cfg.register(NS_PROJECT, OWNER, schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> &'static ConfigManager {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(config);
        config
    }

    #[test]
    fn the_schema_defaults_fit_the_design_height() {
        assert_eq!(
            ScreenScaling::from_config(config()),
            ScreenScaling::default()
        );
    }

    #[test]
    fn every_setting_reaches_the_scale() {
        for (key, value) in [
            ("scale_rule", ConfigValue::String("fit_width".into())),
            ("scale", ConfigValue::Float(2.0)),
        ] {
            let config = config();
            config
                .owner_handle(NS_PROJECT, OWNER)
                .unwrap()
                .set(key, value)
                .unwrap();
            assert_ne!(
                ScreenScaling::from_config(config),
                ScreenScaling::default(),
                "`{key}` reaches nothing"
            );
        }
    }

    #[test]
    fn the_players_sizes_are_read_and_kept_in_range() {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(PlayerSizes::from_config(config), PlayerSizes::default());
        let number = |key: &'static str| SchemaEntry::new(key, ConfigValue::Float(1.0));
        let schema = NamespaceSchema::new("Accessibility", "")
            .setting(INTERFACE, number(INTERFACE))
            .setting(SUBTITLES, number(SUBTITLES));
        let _ = config.register(NS_PROJECT, PLAYER_OWNER, schema);
        let owner = config.owner_handle(NS_PROJECT, PLAYER_OWNER).unwrap();
        owner.set(INTERFACE, ConfigValue::Float(9.0)).unwrap();
        owner.set(SUBTITLES, ConfigValue::Float(1.25)).unwrap();
        let sizes = PlayerSizes::from_config(config);
        assert_eq!((sizes.interface, sizes.subtitles), (1.5, 1.25));
    }

    #[test]
    fn each_rule_fits_its_side() {
        let design = Vec2::new(1920.0, 1080.0);
        // A 4:3 output: narrower than the design.
        let output = [1440, 1080];
        let at = |rule| ScreenScaling { rule, scale: 1.0 }.pixels_per_unit(design, output);
        assert_eq!(at(ScaleRule::FitHeight), 1.0);
        assert_eq!(at(ScaleRule::FitWidth), 0.75);
        assert_eq!(at(ScaleRule::FitInside), 0.75);
        assert_eq!(at(ScaleRule::Pixels), 1.0);
        let doubled = ScreenScaling {
            scale: 2.0,
            ..ScreenScaling::default()
        };
        assert_eq!(doubled.pixels_per_unit(design, [3840, 2160]), 4.0);
    }
}
