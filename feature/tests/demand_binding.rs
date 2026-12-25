//! Where the programs of this crate declare the texture-demand buffer and the
//! feedback guard's inputs: the feedback pass's group puts them
//! (`MaterialBindingConfig::demand_binding`, `feedback_depth_binding`,
//! `feedback_params_binding` after the table's own bindings; a screen layer's
//! stops at the buffer), and a drawing pass declares none (a shader with a
//! storage write has side effects, which switches off early depth rejection).
//! Every program validates in both binding tiers.

use helio_mats::{
    declared_demand_binding, MaterialBindingConfig, MaterialBindingMode, ProgramRole,
};
use helio_pass_ui::{shader_source, UiLayerKind};

fn binding_of(source: &str, name: &str) -> Option<u32> {
    let line = source.lines().find(|line| line.contains(name))?;
    let open = line.find("@binding(")? + "@binding(".len();
    line[open..][..line[open..].find(')')?].trim().parse().ok()
}

fn tiers() -> [MaterialBindingConfig; 2] {
    [
        MaterialBindingConfig {
            mode: MaterialBindingMode::BindingArray,
            max_textures: 4,
        },
        MaterialBindingConfig {
            mode: MaterialBindingMode::Expanded,
            max_textures: 4,
        },
    ]
}

#[test]
fn the_feedback_programs_declare_their_bindings_where_the_layouts_bind_them() {
    for config in tiers() {
        let screen = shader_source(UiLayerKind::Screen, config, ProgramRole::Feedback);
        assert_eq!(
            declared_demand_binding(&screen),
            Some((1, config.demand_binding(0))),
            "{:?}",
            config.mode
        );
        // A screen widget has no depth test: nothing to guard.
        assert_eq!(binding_of(&screen, "var texture_feedback_depth:"), None);

        let world = shader_source(UiLayerKind::World, config, ProgramRole::Feedback);
        assert_eq!(
            declared_demand_binding(&world),
            Some((1, config.demand_binding(0))),
            "{:?}",
            config.mode
        );
        assert_eq!(
            binding_of(&world, "var texture_feedback_depth:"),
            Some(config.feedback_depth_binding(0)),
            "{:?}",
            config.mode
        );
        assert_eq!(
            binding_of(&world, "var<storage, read> texture_feedback:"),
            Some(config.feedback_params_binding(0)),
            "{:?}",
            config.mode
        );
    }
}

#[test]
fn a_drawing_program_declares_nothing_to_record_with() {
    for config in tiers() {
        for kind in [UiLayerKind::Screen, UiLayerKind::World] {
            let program = shader_source(kind, config, ProgramRole::Shading);
            assert_eq!(declared_demand_binding(&program), None);
            assert!(!program.contains("texture_feedback_depth:"));
            assert!(!program.contains("var<storage, read> texture_feedback:"));
            assert!(!program.contains("atomic<u32>"));
            assert!(!program.contains("fn fs_feedback"));
        }
    }
}

fn validate(name: &str, source: &str) -> naga::Module {
    let resolved = helio_core::shader::resolve(source);
    let module = naga::front::wgsl::parse_str(&resolved)
        .unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(&resolved)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    module
}

#[test]
fn every_program_validates_in_both_tiers_and_only_the_feedback_entry_writes_nothing() {
    for config in tiers() {
        for kind in [UiLayerKind::Screen, UiLayerKind::World] {
            for role in [ProgramRole::Shading, ProgramRole::Feedback] {
                let name = format!("{kind:?} {role:?} {:?}", config.mode);
                let module = validate(&name, &shader_source(kind, config, role));
                let feedback = module.entry_points.iter().find(|e| e.name == "fs_feedback");
                match role {
                    ProgramRole::Shading => assert!(feedback.is_none(), "{name}"),
                    ProgramRole::Feedback => {
                        let entry = feedback.unwrap_or_else(|| panic!("{name}: fs_feedback"));
                        assert!(entry.function.result.is_none(), "{name}: writes nothing");
                    }
                }
            }
        }
    }
}
