use runec::clientscript::format::Format;
use runec::ide::Color;
use runec::project::{Options, Project, SourceId, Target};
use runec::sources::Scope;
use runec::symbol::SymbolRegistry;
use runec::types::Type;

fn project() -> Project {
    let mut registry = SymbolRegistry::new();
    registry.register_command("paint".into(), 1, vec![Type::Colour], vec![]);
    registry.register_command("ignore".into(), 2, vec![Type::Int], vec![]);
    Project::new(Target::Rune, registry, Options::default())
}

fn previews(project: &Project, source: SourceId) -> Vec<(String, Color)> {
    let document = project.document(source).unwrap();
    project
        .document_colors(source)
        .into_iter()
        .map(|color| (document.text[color.range].to_string(), color.color))
        .collect()
}

const RED: Color = Color {
    red: 1.0,
    green: 0.0,
    blue: 0.0,
    alpha: 1.0,
};
const GREEN: Color = Color {
    red: 0.0,
    green: 1.0,
    blue: 0.0,
    alpha: 1.0,
};

#[test]
fn script_colors_follow_types_constants_and_unsaved_definitions() {
    let mut project = project();
    let constants = project.open_config(
        "colour.constant",
        Scope::Global,
        1,
        "^red_rgb=0xFF0000\n^green_rgb=0xFF00\n",
        "constant",
    );
    let text = "[proc,test]()(rgb)\ndef_rgb $value = ^red_rgb;\npaint(/* colour */ 16711680);\nignore(0xff0000);\nignore(^red_rgb);\n// paint(0xff0000);\nreturn(0x00ff00);\n";
    let source = project.open("test.rs2", Scope::Rune, 1, text);
    assert_eq!(
        previews(&project, constants),
        vec![("0xFF0000".into(), RED), ("0xFF00".into(), GREEN)]
    );
    assert_eq!(
        previews(&project, source),
        vec![
            ("^red_rgb".into(), RED),
            ("16711680".into(), RED),
            ("^red_rgb".into(), RED),
            ("0x00ff00".into(), GREEN)
        ]
    );
    let colors = project.document_colors(source);
    assert!(
        project
            .color_presentation(source, colors[0].range.clone(), GREEN)
            .is_none()
    );
    project
        .update(constants, 2, "^red_rgb=0x00FF00\n^green_rgb=0xFF00\n")
        .unwrap();
    assert_eq!(previews(&project, source)[0].1, GREEN);
}

#[test]
fn cs2_swatches_follow_declared_types_including_individual_return_slots() {
    let mut project = Project::new(
        Target::Client(Format::parse("21=Return\n").unwrap()),
        SymbolRegistry::new(),
        Options::default(),
    );
    let text = "[proc,test]()(coord, colour)\n\
                def_colour $background = 0x222222;\n\
                $background = 0xbbbbbb;\n\
                def_int $colour5 = 0x222222;\n\
                def_colour $masked = calc($colour5 * 256);\n\
                ~paint(0xff0000);\n\
                return(0_41_51_35_35, 0x00ff00);\n\
                [proc,paint](colour $value)\n\
                $value = 0xff0000;\n";
    let source = project.open("test.cs2", Scope::Client, 1, text);
    let gray = |channel: f64| Color {
        red: channel / 255.0,
        green: channel / 255.0,
        blue: channel / 255.0,
        alpha: 1.0,
    };
    assert_eq!(
        previews(&project, source),
        vec![
            ("0x222222".into(), gray(34.0)),
            ("0xbbbbbb".into(), gray(187.0)),
            ("0xff0000".into(), RED),
            ("0x00ff00".into(), GREEN),
            ("0xff0000".into(), RED),
        ]
    );
    let start = text.find("0x222222").unwrap();
    let edit = project
        .color_presentation(source, start..start + 8, GREEN)
        .unwrap();
    assert_eq!(edit.replacement, "0x00ff00");
}

#[test]
fn cs2_colour_encodings_follow_nested_calls_comparisons_and_edits() {
    let mut registry = SymbolRegistry::new();
    registry.register_command(
        "draw".into(),
        1,
        vec![Type::Hsl, Type::Rgb15, Type::ColourIndex],
        vec![],
    );
    registry.register_command("pack".into(), 2, vec![Type::Argb], vec![Type::Rgb15]);
    registry.register_command("hsvtorgb".into(), 3, vec![Type::Int], vec![]);
    let mut project = Project::new(
        Target::Client(Format::parse("21=Return\n").unwrap()),
        registry,
        Options::default(),
    );
    project.open_config(
        "colour.constant",
        Scope::Global,
        1,
        "^shade=960\n",
        "constant",
    );
    let text = "[proc,test](hsl $tone)(hsl32, gray12, colourindex)\n\
                def_rgb15 $short = 31744;\n\
                $short = 992;\n\
                if (960 ! $tone) {\n\
                    draw(^shade, pack(/* 😀 */ 0x80ff0000), ^shade);\n\
                }\n\
                hsvtorgb(960);\n\
                return(0x00000038, 2048, 0xff0000);\n";
    let source = project.open("packed.cs2", Scope::Client, 1, text);
    let swatches = project.document_colors(source);
    let edits = swatches
        .iter()
        .map(|swatch| {
            let edit = project.color_presentation(source, swatch.range.clone(), GREEN);
            (&text[swatch.range.clone()], edit.map(|e| e.replacement))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        edits,
        [
            ("31744", Some("992".into())),
            ("992", Some("992".into())),
            ("960", Some("22464".into())),
            ("^shade", None),
            ("0x80ff0000", Some("0xff00ff00".into())),
            ("0x00000038", Some("0x01c1542a".into())),
            ("2048", Some("2929".into())),
        ]
    );
    assert_eq!(swatches[0].color, RED);
    assert_eq!(swatches[1].color, GREEN);
    assert_eq!(swatches[2].color, swatches[3].color);
    assert_eq!(
        swatches[4].color,
        Color {
            alpha: 128.0 / 255.0,
            ..RED
        }
    );
    assert_eq!(swatches[5].color.red, 0.65625);
    assert_eq!(swatches[6].color.red, 0.5);
}

#[test]
fn typed_constants_and_config_values_use_their_declared_encoding() {
    let mut registry = SymbolRegistry::new();
    registry.register_constant("packed".into(), Type::Rgb15, Some(31744), None);
    registry.register_constant("index_rgb".into(), Type::ColourIndex, Some(42), None);
    let mut project = Project::new(Target::Rune, registry, Options::default());
    let constants = project.open_config(
        "colour.constant",
        Scope::Global,
        1,
        "^packed=31744\n^index_rgb=42\n^other_gray12=4096\n",
        "constant",
    );
    assert_eq!(
        previews(&project, constants),
        vec![
            ("31744".into(), RED),
            (
                "4096".into(),
                Color {
                    green: 1.0,
                    blue: 1.0,
                    ..RED
                }
            ),
        ]
    );
    let source = project.open(
        "test.rs2",
        Scope::Rune,
        1,
        "[proc,test]\ndef_int $a = ^packed;\ndef_int $b = ^index_rgb;\n",
    );
    assert_eq!(previews(&project, source), vec![("^packed".into(), RED)]);
    let source = project.open_config(
        "test.enum",
        Scope::Global,
        1,
        "[test]\ninputtype=colourindex\noutputtype=rgb15\nval=31744,992\ndefault=31744\n",
        "enum",
    );
    assert_eq!(
        previews(&project, source),
        vec![("992".into(), GREEN), ("31744".into(), RED)]
    );
}

#[test]
fn cache_color_formats_preserve_encoding_and_ignore_palette_ids() {
    let mut project = project();
    let model = project.open_config("test.obj", Scope::Rune, 1, "[test]\nrecol1s=31744\nrecolhsl1d=960\nrecolhsl2d=65536\nrecolpalette1=10\nretex1s=31744\n", "obj");
    let colors = project.document_colors(model);
    assert_eq!(colors.len(), 2);
    assert_eq!(colors[0].color, RED);
    assert!(
        colors[1].color.red > 0.97 && colors[1].color.green < 0.2 && colors[1].color.blue < 0.1
    );
    assert_eq!(
        project
            .color_presentation(model, colors[0].range.clone(), GREEN)
            .unwrap()
            .replacement,
        "992"
    );
    assert_eq!(
        project
            .color_presentation(model, colors[1].range.clone(), GREEN)
            .unwrap()
            .replacement,
        "22464"
    );
    assert_eq!(
        project
            .color_presentation(model, colors[1].range.clone(), colors[1].color)
            .unwrap()
            .replacement,
        "960"
    );
    let interface = project.open_config(
        "test.if3",
        Scope::Rune,
        1,
        "[text]\ncolour=0xffffffff\n",
        "if3",
    );
    let color = project.document_colors(interface).remove(0);
    assert_eq!(color.color.alpha, 1.0);
    assert_eq!(
        project
            .color_presentation(interface, color.range, GREEN)
            .unwrap()
            .replacement,
        "0xff00ff00"
    );
    let particle = project.open_config(
        "test.particleemitter",
        Scope::Rune,
        1,
        "[test]\nrgbatarget=-65536\n",
        "particleemitter",
    );
    let color = project.document_colors(particle).remove(0);
    assert_eq!(color.color, RED);
    assert_eq!(
        project
            .color_presentation(
                particle,
                color.range,
                Color {
                    alpha: 128.0 / 255.0,
                    ..GREEN
                }
            )
            .unwrap()
            .replacement,
        "-2147418368"
    );
    project
        .update(particle, 2, "[test]\nrgbatarget=16711680\n")
        .unwrap();
    let color = project.document_colors(particle).remove(0);
    assert_eq!(
        project
            .color_presentation(particle, color.range, GREEN)
            .unwrap()
            .replacement,
        "-16711936"
    );
    let npc = project.open_config(
        "test.npc",
        Scope::Rune,
        1,
        "[test]\nspotshadowcolour=960,960\n",
        "npc",
    );
    let color = project.document_colors(npc).remove(0);
    assert_eq!(
        project
            .color_presentation(
                npc,
                color.range,
                Color {
                    red: 0.0,
                    green: 0.0,
                    blue: 1.0,
                    alpha: 1.0
                }
            )
            .unwrap()
            .replacement,
        "-21568"
    );
}

#[test]
fn declared_config_colors_and_conditional_texture_fields() {
    let mut project = project();
    let source = project.open_config(
        "test.enum",
        Scope::Global,
        1,
        "[test]\ninputtype=int\noutputtype=rgb\nval=16711680,16711680\ndefault=65280\n",
        "enum",
    );
    assert_eq!(
        previews(&project, source),
        vec![("16711680".into(), RED), ("65280".into(), GREEN)]
    );
    let source = project.open_config("test.texture", Scope::Global, 1, "[texture]\ncolor=1\n[op1]\ntype=constant_color\ncolor=0xff0000\n[op2]\ntype=color_replace\ntarget_color=0x00ff00\n", "texture");
    assert_eq!(
        previews(&project, source),
        vec![("0xff0000".into(), RED), ("0x00ff00".into(), GREEN)]
    );
    let source = project.open_config(
        "test.wma",
        Scope::Global,
        1,
        "[0]\nbackground=0xffffffff\n[1]\nbackground=0xff0000\n",
        "wma",
    );
    assert_eq!(previews(&project, source), vec![("0xff0000".into(), RED)]);
    let source = project.open_config(
        "test.if",
        Scope::Rune,
        1,
        "[test]\ncolour=ff0000\nactivecolour=00ff00\n",
        "if",
    );
    assert_eq!(
        previews(&project, source),
        vec![("ff0000".into(), RED), ("00ff00".into(), GREEN)]
    );
    let source = project.open(
        "tags.rs2",
        Scope::Rune,
        1,
        "[proc,tags]\nmes(\"@red@red@gre@green\");\n",
    );
    assert_eq!(
        previews(&project, source),
        vec![("@red@".into(), RED), ("@gre@".into(), GREEN)]
    );
}

#[test]
fn map_model_loading_and_procedural_texture_colors() {
    let mut project = project();
    let source = project.open_config("test.jm2", Scope::Rune, 1, "==== ENV ====\nsun_color=0xff0000\nfog_color=0x00ff00\n==== LIGHTS ====\n0: hsl=960 colors=960,960\n", "jm2");
    let colors = previews(&project, source);
    assert_eq!(colors.len(), 3);
    assert_eq!(colors[0].1, RED);
    assert_eq!(colors[1].1, GREEN);
    let source = project.open_config(
        "test.model",
        Scope::Rune,
        1,
        "face0.colour=960\nface0.texture=960\n",
        "model",
    );
    assert_eq!(project.document_colors(source).len(), 1);
    let source = project.open_config(
        "test.screen",
        Scope::Rune,
        1,
        "[text]\ntext_colour=4294901760\nwidth=4294901760\n",
        "screen",
    );
    assert_eq!(previews(&project, source), vec![("4294901760".into(), RED)]);
    let source = project.open_config("test.texture", Scope::Rune, 1, "[op1]\ntype=gradient_map\nstops=custom;0,0xff0000;4096,0x00ff00\n[op2]\ntype=vector_graphics\nshapes=rectangle,0,0,4096,4096,2048,-1,1\n[op3]\ntype=vector_graphics\nshapes=line,0,0,4096,4096,0xff0000,1\nmonochrome=no\n", "texture");
    let colors = previews(&project, source);
    assert_eq!(colors.len(), 4);
    assert_eq!(colors[0].1, RED);
    assert_eq!(colors[1].1, GREEN);
    assert_eq!(
        colors[2].1,
        Color {
            red: 0.5,
            green: 0.5,
            blue: 0.5,
            alpha: 1.0
        }
    );
    assert_eq!(colors[3].1, RED);
    let source = project.open_config(
        "floorcol.txt",
        Scope::Rune,
        1,
        "cliff=00000038,00ff0000\n",
        "floorcol",
    );
    let colors = project.document_colors(source);
    assert_eq!(colors.len(), 2);
    assert_eq!(
        colors[0].color,
        Color {
            red: 0.65625,
            green: 0.65625,
            blue: 0.65625,
            alpha: 1.0
        }
    );
    assert_eq!(colors[1].color, RED);
    assert_eq!(
        project
            .color_presentation(source, colors[0].range.clone(), colors[0].color)
            .unwrap()
            .replacement,
        "00000038"
    );
    assert_eq!(
        project
            .color_presentation(source, colors[1].range.clone(), GREEN)
            .unwrap()
            .replacement,
        "0000ff00"
    );
}
