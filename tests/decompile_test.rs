use runec::bytecode::{Opcode, Operand};
use runec::clientscript::{
    self, HookArg, Source,
    decode::Script,
    decompile::{self, Names},
    format::Format,
};
use runec::compiler::Compiler;
use runec::symbol::SymbolRegistry;
use runec::typechecker::TypeChecker;
use runec::types::Type;
use std::collections::HashMap;
use std::path::Path;

struct TestNames;
impl Names for TestNames {
    fn name(&self, kind: &str, id: u32) -> String {
        if kind == "clientscript" && id == 1 {
            "[proc,value]".into()
        } else if kind == "clientscript" && id == 2 {
            "[clientscript,callback]".into()
        } else if kind == "clientscript" {
            format!("[proc,clientscript_{id}]")
        } else {
            format!("{kind}_{id}")
        }
    }
}

fn test_ids(last: u32) -> HashMap<String, i32> {
    (1..=last)
        .map(|id| (TestNames.name("clientscript", id), id as i32))
        .collect()
}

#[test]
fn inference_rejects_missing_or_inconsistent_triggers() {
    struct Mislabeled(u32, &'static str);
    impl Names for Mislabeled {
        fn name(&self, kind: &str, id: u32) -> String {
            if kind == "clientscript" && id == self.0 {
                self.1.into()
            } else {
                TestNames.name(kind, id)
            }
        }
    }

    let format = Format::parse(
        "0=PushConstantInt\n3=PushConstantString\n21=Return\n40=GosubWithParams\n1407=set_hook\n",
    )
    .unwrap();
    let mut registry = SymbolRegistry::new();
    let params = vec![Type::ClientScript, Type::String];
    registry.register_command("set_hook".into(), 1407, params.clone(), vec![]);
    registry.set_command_behavior("set_hook", true, Some(false), None);
    let commands = [clientscript::Command {
        opcode: 1407,
        name: "set_hook".into(),
        params,
        returns: vec![],
        component_last: false,
        kind: clientscript::CommandKind::Hook,
    }];
    let source = Source::parse(
        "[proc,value]\n~clientscript_3;\nset_hook(callback, \"\");\n\
         [clientscript,callback]\n[proc,clientscript_3]\n\
         [proc,clientscript_4]()(int)\nreturn(3);\n[proc,clientscript_5]\n~clientscript_3;\n",
        Path::new("triggers.cs2"),
    )
    .unwrap();
    clientscript::register(&source.file, &test_ids(5), &mut registry).unwrap();
    let scripts = source
        .compile(&registry, &format)
        .unwrap()
        .into_iter()
        .map(|(id, bytes)| (id as u32, Script::decode(&bytes, &format).unwrap()))
        .collect();
    let infer = |names: &dyn Names, hook| {
        decompile::infer_signatures(
            &scripts,
            &[vec![HookArg::Int(hook)]],
            names,
            &HashMap::new(),
            &commands,
            &mut registry.clone(),
        )
    };
    for (id, name, expected) in [
        (3, "[clientscript,clientscript_3]", "proc"),
        (4, "clientscript_4", "proc"),
        (5, "[proc,clientscript_5]", "clientscript"),
        (5, "clientscript_5", "clientscript"),
    ] {
        let names = Mislabeled(id, name);
        let signatures = infer(&names, 2).unwrap();
        let text = decompile::decompile(
            &scripts[&id],
            id,
            &names,
            &signatures,
            &HashMap::new(),
            &commands,
            &registry,
        )
        .unwrap();
        assert!(
            text.starts_with(&format!("[{expected},clientscript_{id}]")),
            "{text}"
        );
    }
    infer(&TestNames, 5).unwrap();
    for (id, name, expected) in [
        (1, "value", "Missing clientscript trigger"),
        (2, "[proc,callback]", "expected clientscript"),
        (3, "[clientscript,called]", "expected proc"),
        (4, "[clientscript,returning]", "expected proc"),
    ] {
        let result = infer(&Mislabeled(id, name), -1);
        let error = result.err().expect("accepted incorrect trigger");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
    let error = infer(&TestNames, 3)
        .err()
        .expect("proc used as an interface hook");
    assert!(
        error.to_string().contains("expected clientscript"),
        "{error:#}"
    );
}

#[test]
fn digit_leading_object_names_follow_the_lexer() {
    struct Objects;
    impl Names for Objects {
        fn name(&self, kind: &str, id: u32) -> String {
            match (kind, id) {
                ("obj", 1) => "3doseadvanced_hunter_potion".into(),
                ("obj", 2) => "0x12".into(),
                _ => TestNames.name(kind, id),
            }
        }
    }
    let mut registry = SymbolRegistry::new();
    registry.register_entity_id("3doseadvanced_hunter_potion".into(), Type::Obj, 1);
    registry.register_entity_id("0x12".into(), Type::Obj, 2);
    let signature = decompile::Signature {
        param_types: vec![Type::Obj, Type::Obj],
        ..Default::default()
    };
    let text = decompile::component_hook_text(
        &[HookArg::Int(2), HookArg::Int(1), HookArg::Int(2)],
        None,
        &HashMap::from([(2, signature)]),
        &Objects,
        &registry,
    )
    .unwrap();
    assert_eq!(text, r#"callback(3doseadvanced_hunter_potion, "0x12")"#);
}

#[test]
fn empty_strings_use_the_registered_empty_constant() {
    let format = Format::parse("3=PushConstantString\n21=Return\n").unwrap();
    let path = Path::new("value.cs2");
    let source = Source::parse("[proc,value]()(string)\nreturn(\"\");", path).unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let bytes = source.compile(&registry, &format).unwrap().remove(0).1;
    let scripts = HashMap::from([(1, Script::decode(&bytes, &format).unwrap())]);
    let signatures = decompile::signatures(&scripts);
    for value in [None, Some(" "), Some("")] {
        if let Some(value) = value {
            registry.register_constant(
                "string_empty".into(),
                Type::String,
                None,
                Some(value.into()),
            );
        }
        let text = decompile::decompile(
            &scripts[&1],
            1,
            &TestNames,
            &signatures,
            &HashMap::new(),
            &[],
            &registry,
        )
        .unwrap();
        let expected = if value == Some("") {
            "^string_empty"
        } else {
            "\"\""
        };
        assert_eq!(
            text,
            format!("[proc,value]()(string)\nreturn({expected});\n")
        );
        let rebuilt = Source::parse(&text, path)
            .unwrap()
            .compile(&registry, &format)
            .unwrap();
        assert_eq!(rebuilt[0].1, bytes);
    }
}

#[test]
fn quoted_hooks_preserve_arguments_transmits_and_clearing() {
    for explicit in [false, true] {
        for transmits in [false, true] {
            let format = Format::parse(
                "0=PushConstantInt\n3=PushConstantString\n21=Return\n1407=set_hook\n",
            )
            .unwrap();
            let mut registry = SymbolRegistry::new();
            registry.register_constant(
                "string_empty".into(),
                Type::String,
                None,
                Some(String::new()),
            );
            let mut params = vec![Type::ClientScript, Type::String];
            if explicit {
                params.push(Type::Component);
            }
            registry.register_command("set_hook".into(), 1407, params.clone(), vec![]);
            registry.set_command_behavior("set_hook", true, Some(explicit), None);
            registry.set_script_id("clientscript", "callback", 2);
            registry.register_script(
                "callback".into(),
                "clientscript".into(),
                vec![Type::Int, Type::String],
                vec![],
            );
            registry.set_stack_script("clientscript", "callback");
            registry.register_entity_id(
                "interface_762:com95".into(),
                Type::Component,
                762 << 16 | 95,
            );
            let component = if explicit {
                ", interface_762:com95"
            } else {
                ""
            };
            let triggers = if transmits { ", 5, 9, 2" } else { "" };
            let suffix = if transmits { "Y" } else { "" };
            let text = format!(
                "[proc,value]\nset_hook(callback, 7, \"hello\"{triggers}, \"is{suffix}\"{component});\nset_hook(callback, 8, \"\", \"is\"{component});\nset_hook(null, \"\"{component});"
            );
            let source = Source::parse(&text, Path::new("hook.cs2")).unwrap();
            clientscript::register(
                &source.file,
                &HashMap::from([("[proc,value]".into(), 1)]),
                &mut registry,
            )
            .unwrap();
            let bytes = source.compile(&registry, &format).unwrap().remove(0).1;
            let script = Script::decode(&bytes, &format).unwrap();
            let scripts = HashMap::from([(1, script)]);
            let commands = vec![clientscript::Command {
                opcode: 1407,
                name: "set_hook".into(),
                params,
                returns: vec![],
                component_last: false,
                kind: if explicit {
                    clientscript::CommandKind::HookComponent
                } else {
                    clientscript::CommandKind::Hook
                },
            }];
            let text = decompile::decompile(
                &scripts[&1],
                1,
                &TestNames,
                &decompile::signatures(&scripts),
                &HashMap::new(),
                &commands,
                &registry,
            )
            .unwrap();
            assert!(text.starts_with("[proc,value]\n"), "{text}");
            assert!(
                text.contains("set_hook(\"callback(7, \\\"hello\\\")"),
                "{text}"
            );
            assert!(
                text.contains("set_hook(\"callback(8, ^string_empty)\""),
                "{text}"
            );
            assert!(
                text.contains(&format!("set_hook(null{component});")),
                "{text}"
            );
            if transmits {
                assert!(text.contains("{5, 9}"), "{text}");
            }
            let rebuilt = Source::parse(&text, Path::new("rebuilt.cs2"))
                .unwrap()
                .compile(&registry, &format)
                .unwrap()
                .remove(0)
                .1;
            assert_eq!(bytes, rebuilt);
        }
    }
}

#[test]
fn named_transmit_triggers_compile_as_ids_and_decompile_as_names() {
    for (command, kind, name, id) in [
        ("cc_setonvartransmit", "varp", "bank_open", 90),
        ("cc_setonvarctransmit", "varc", "varclient_192", 192),
        ("cc_setonvarcstrtransmit", "varcstr", "varclient_352", 352),
        ("cc_setoninvtransmit", "inv", "tradeoffer", 94),
        ("cc_setonstattransmit", "stat", "magic", 6),
    ] {
        let format = Format::parse(&format!(
            "0=PushConstantInt\n3=PushConstantString\n21=Return\n1407={command}\n"
        ))
        .unwrap();
        let mut registry = SymbolRegistry::new();
        let params = vec![Type::ClientScript, Type::String];
        registry.register_command(command.into(), 1407, params.clone(), vec![]);
        registry.set_command_behavior(command, true, Some(false), None);
        registry.set_script_id("clientscript", "callback", 2);
        registry.register_script("callback".into(), "clientscript".into(), vec![], vec![]);
        if kind.starts_with("var") {
            // String varcs also work without a pack entry, as with %varcs_N.
            if kind != "varcstr" {
                registry.register_game_var(name.into(), Type::Int, id, kind.into());
            }
        } else {
            registry.register_entity_id(name.into(), Type::from_name(kind).unwrap(), id);
        }
        let source = Source::parse(
            &format!("[proc,value]\n{command}(\"callback(){{{name}}}\");\n"),
            Path::new("hook.cs2"),
        )
        .unwrap();
        clientscript::register(
            &source.file,
            &HashMap::from([("[proc,value]".into(), 1)]),
            &mut registry,
        )
        .unwrap();
        let script = Compiler::new(&registry).compile_script(&source.file.scripts[0]);
        let ints: Vec<_> = script
            .instructions
            .iter()
            .filter_map(
                |instruction| match (&instruction.opcode, &instruction.operand) {
                    (Opcode::PushConstantInt, Operand::Int(value)) => Some(*value),
                    _ => None,
                },
            )
            .collect();
        assert_eq!(ints, vec![2, id, 1], "{command}");
        let bytes = source.compile(&registry, &format).unwrap().remove(0).1;
        let script = Script::decode(&bytes, &format).unwrap();
        let scripts = HashMap::from([(1, script)]);
        let commands = vec![clientscript::Command {
            opcode: 1407,
            name: command.into(),
            params,
            returns: vec![],
            component_last: false,
            kind: clientscript::CommandKind::Hook,
        }];
        let text = decompile::decompile(
            &scripts[&1],
            1,
            &TestNames,
            &decompile::signatures(&scripts),
            &HashMap::new(),
            &commands,
            &registry,
        )
        .unwrap();
        assert!(text.contains(&format!("{{{name}}}")), "{text}");
        let rebuilt = Source::parse(&text, Path::new("rebuilt.cs2"))
            .unwrap()
            .compile(&registry, &format)
            .unwrap()
            .remove(0)
            .1;
        assert_eq!(bytes, rebuilt);
    }
}

#[test]
fn punctuation_distinguishes_script_names_and_hooks() {
    struct NamesWithPunctuation;
    impl Names for NamesWithPunctuation {
        fn name(&self, _: &str, id: u32) -> String {
            [
                "[proc,.offset]",
                "[clientscript,page+]",
                "[clientscript,page-]",
                "[clientscript,page++]",
                "[clientscript,page--]",
            ][id as usize]
                .into()
        }
    }
    let names = NamesWithPunctuation;
    let mut registry = SymbolRegistry::new();
    assert_eq!(decompile::script_name(&names, 0), ".offset");
    for id in 0..5 {
        let key = names.name("clientscript", id);
        assert_eq!(decompile::script_key(&names, id), key);
        let file = clientscript::parse(&key, Path::new("punctuation.cs2")).unwrap();
        clientscript::register(&file, &HashMap::from([(key, id as i32)]), &mut registry).unwrap();
    }
    for id in 1..5 {
        let values = [HookArg::Int(id)];
        let text =
            decompile::component_hook_text(&values, None, &HashMap::new(), &names, &registry)
                .unwrap();
        let (hook, _) =
            clientscript::component_hook(&format!("{text}()"), None, &registry).unwrap();
        assert_eq!(hook, values);
    }
}

#[test]
fn a_component_hook_reads_back_from_how_it_is_written() {
    let mut registry = SymbolRegistry::new();
    registry.set_script_id("clientscript", "callback", 2);
    registry.register_script(
        "callback".into(),
        "clientscript".into(),
        vec![Type::Component, Type::Boolean, Type::String, Type::Int],
        vec![],
    );
    registry.register_constant("event_com".into(), Type::Int, Some(i32::MIN + 3), None);
    registry.register_game_var("bank_open".into(), Type::Int, 90, "varp".into());
    let values = vec![
        HookArg::Int(2),
        HookArg::Int(i32::MIN + 3),
        HookArg::Int(1),
        HookArg::String("a<br>b".into()),
        HookArg::Int(-1),
    ];
    let signatures = HashMap::from([(
        2,
        decompile::Signature {
            param_types: vec![Type::Component, Type::Boolean, Type::String, Type::Int],
            ..decompile::Signature::default()
        },
    )]);
    let text = decompile::component_hook_text(
        &values,
        Some(("varp", &[90])),
        &signatures,
        &TestNames,
        &registry,
    )
    .unwrap();
    assert_eq!(text, "callback(event_com, true, \"a<br>b\", -1){bank_open}");
    let (read, transmits) = clientscript::component_hook(&text, Some("varp"), &registry).unwrap();
    assert_eq!(read, values);
    assert_eq!(transmits, [90]);
}

#[test]
fn quoted_runclientscript_resolves_client_ids_and_checks_arguments() {
    let mut registry = SymbolRegistry::new();
    registry.register_command(
        "runclientscript".into(),
        5000,
        vec![Type::ClientScript],
        vec![],
    );
    registry.register_command(
        "runclientscriptvararg".into(),
        5013,
        vec![Type::Int],
        vec![],
    );
    registry.register_clientscript("playerdesign4_submit_name".into(), 3944, vec![Type::Int; 3]);
    let path = Path::new("server.rs2");
    let source = clientscript::parse(
        "[proc,run]\nrunclientscript(\"playerdesign4_submit_name(0, 1, 1)\");",
        path,
    )
    .unwrap();
    let mut checker = TypeChecker::new(&registry);
    checker.check_file(&source, path);
    assert!(
        !checker.diagnostics.has_errors(),
        "{:?}",
        checker.diagnostics
    );
    let mut compiler = Compiler::new(&registry);
    let quoted = compiler.compile_script(&source.scripts[0]);
    assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
    let ints: Vec<_> = quoted
        .instructions
        .iter()
        .filter_map(
            |instruction| match (&instruction.opcode, &instruction.operand) {
                (Opcode::PushConstantInt, Operand::Int(value)) => Some(*value),
                _ => None,
            },
        )
        .collect();
    assert_eq!(ints, vec![3944, 0, 1, 1]);
    assert_eq!(quoted.strings, vec![Box::<str>::from("iii")]);
    assert!(quoted.instructions.iter().any(|instruction| {
        matches!(
            (&instruction.opcode, &instruction.operand),
            (Opcode::Command, Operand::Int(5013))
        )
    }));
    let bad = clientscript::parse(
        "[proc,run]\nrunclientscript(\"playerdesign4_submit_name(0)\");",
        path,
    )
    .unwrap();
    let mut checker = TypeChecker::new(&registry);
    checker.check_file(&bad, path);
    assert!(checker.diagnostics.has_errors());
    for call in [
        "runclientscript*(3944, 0, 1, 1)",
        ".runclientscript*(playerdesign4_submit_name)(0, 1, 1)",
        "runclientscript(3944)",
        "runclientscript(playerdesign4_submit_name)",
        "runclientscriptvararg(3944, 0, 1, 1)",
        "runclientscript(\"playerdesign4_submit_name(0, 1, 1)\", 0)",
    ] {
        let source = clientscript::parse(&format!("[proc,run]\n{call};"), path).unwrap();
        let mut checker = TypeChecker::new(&registry);
        checker.check_file(&source, path);
        assert!(
            checker
                .diagnostics
                .errors()
                .iter()
                .any(|diagnostic| diagnostic.line == 2
                    && diagnostic.message.contains("one quoted expression")),
            "{call}: {:?}",
            checker.diagnostics
        );
        let mut compiler = Compiler::new(&registry);
        compiler.compile_script(&source.scripts[0]);
        assert!(
            compiler
                .errors
                .iter()
                .any(|error| error.contains("one quoted expression")),
            "{call}: {:?}",
            compiler.errors
        );
    }
    registry.register_clientscript("empty".into(), 10, vec![]);
    registry.register_clientscript("inventory".into(), 11, vec![Type::Int, Type::String]);
    for (call, opcode, strings) in [
        (r#"runclientscript("empty()")"#, 5000, vec![]),
        (r#".runclientscript("empty()")"#, 5000 | (1 << 16), vec![]),
        (
            r#".runclientscript("inventory(1, \"Remove\")")"#,
            5013 | (1 << 16),
            vec!["Remove", "is"],
        ),
    ] {
        let source = clientscript::parse(&format!("[proc,run]\n{call};"), path).unwrap();
        let mut checker = TypeChecker::new(&registry);
        checker.check_file(&source, path);
        assert!(
            !checker.diagnostics.has_errors(),
            "{:?}",
            checker.diagnostics
        );
        let mut compiler = Compiler::new(&registry);
        let script = compiler.compile_script(&source.scripts[0]);
        assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
        assert_eq!(
            script
                .strings
                .iter()
                .map(|s| s.as_ref())
                .collect::<Vec<_>>(),
            strings
        );
        assert!(script.instructions.iter().any(|instruction| {
            matches!((&instruction.opcode, &instruction.operand),
                (Opcode::Command, Operand::Int(value)) if *value == opcode)
        }));
    }
}

#[test]
fn hook_descriptors_restore_callback_parameter_types() {
    let format =
        Format::parse("0=PushConstantInt\n3=PushConstantString\n21=Return\n1407=set_hook\n")
            .unwrap();
    let mut registry = SymbolRegistry::new();
    let params = vec![Type::ClientScript, Type::String];
    registry.register_command("set_hook".into(), 1407, params.clone(), vec![]);
    registry.set_command_behavior("set_hook", true, Some(false), None);
    for (name, ty, id) in [
        ("fontmetrics_2", Type::FontMetrics, 2),
        ("vorbis_3", Type::Vorbis, 3),
        ("chatcat_4", Type::ChatCat, 4),
        ("chatphrase_5", Type::ChatPhrase, 5),
    ] {
        registry.register_entity_id(name.into(), ty, id);
    }
    let source = Source::parse("[proc,value]\nset_hook(callback, 1, fontmetrics_2, vorbis_3, chatcat_4, chatphrase_5, \"zf\u{00ab}ke\");\n[clientscript,callback](int $a, int $b, int $c, int $d, int $e)\n", Path::new("hooks.cs2")).unwrap();
    clientscript::register(
        &source.file,
        &HashMap::from([
            ("[proc,value]".into(), 1),
            ("[clientscript,callback]".into(), 2),
        ]),
        &mut registry,
    )
    .unwrap();
    let original: HashMap<_, _> = source
        .compile(&registry, &format)
        .unwrap()
        .into_iter()
        .map(|(id, bytes)| (id as u32, bytes))
        .collect();
    let scripts = original
        .iter()
        .map(|(&id, bytes)| (id, Script::decode(bytes, &format).unwrap()))
        .collect();
    let commands = vec![clientscript::Command {
        opcode: 1407,
        name: "set_hook".into(),
        params,
        returns: vec![],
        component_last: false,
        kind: clientscript::CommandKind::Hook,
    }];
    let signatures = decompile::infer_signatures(
        &scripts,
        &[],
        &TestNames,
        &HashMap::new(),
        &commands,
        &mut registry,
    )
    .unwrap();
    assert_eq!(
        signatures[&2].param_types,
        vec![
            Type::Char,
            Type::FontMetrics,
            Type::Vorbis,
            Type::ChatCat,
            Type::ChatPhrase
        ]
    );
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &commands,
        &registry,
    )
    .unwrap();
    assert!(
        text.contains(
            "set_hook(\"callback(1, fontmetrics_2, vorbis_3, chatcat_4, chatphrase_5)\")"
        ),
        "{text}"
    );
    assert_eq!(
        Source::parse(&text, Path::new("rebuilt.cs2"))
            .unwrap()
            .compile(&registry, &format)
            .unwrap()
            .remove(0)
            .1,
        original[&1]
    );
}

#[test]
fn a_zero_or_one_compare_reads_by_type_and_packs_the_same() {
    let format = Format::parse(
        "0=PushConstantInt\n1=PushVarp\n6=Branch\n7=BranchNot\n21=Return\n86=BranchIfTrue\n87=BranchIfFalse\n",
    )
    .unwrap();
    let source = Source::parse(
        "[proc,value]()\n\
         if (%varp_1 = false) { return; }\n\
         if (%varp_1 = true) { return; }\n\
         if (%varp_2 = 0) { return; }\n\
         if (%varp_2 = 1) { return; }\n\
         if (%varp_2 ! 1) { return; }\n",
        Path::new("virtual:input"),
    )
    .unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    registry.register_game_var("varp_1".into(), Type::Boolean, 1, "varp".into());
    registry.register_game_var("varp_2".into(), Type::Int, 2, "varp".into());
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let original = source.compile(&registry, &format).unwrap().remove(0).1;
    let script = Script::decode(&original, &format).unwrap();
    let count = |opcode: u16| {
        script
            .opcodes
            .iter()
            .filter(|&&other| other == opcode)
            .count()
    };
    assert_eq!((count(87), count(86), count(7)), (2, 2, 1));
    let scripts = HashMap::from([(1, script)]);
    let signatures = decompile::signatures(&scripts);
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &[],
        &registry,
    )
    .unwrap();
    for condition in [
        "%varp_1 = false",
        "%varp_1 = true",
        "%varp_2 = 0",
        "%varp_2 = 1",
        "%varp_2 ! 1",
    ] {
        assert!(text.contains(condition), "{condition} in {text}");
    }
    let restored = Source::parse(&text, Path::new("virtual:restored")).unwrap();
    assert_eq!(
        original,
        restored.compile(&registry, &format).unwrap().remove(0).1
    );
}

#[test]
fn decompiler_roundtrips_remapped_opcodes_and_footer_layouts() {
    for definition in [
        "61000=PushConstantInt\n62000=Return\n",
        "61000=PushConstantInt\n62000=Return\n63000=PushConstantLong\n64000=Switch\n",
    ] {
        let format = Format::parse(definition).unwrap();
        let source = Source::parse(
            "[proc,value]()(int)\nreturn(42);",
            Path::new("virtual:input"),
        )
        .unwrap();
        let ids = HashMap::from([("[proc,value]".into(), 1)]);
        let mut registry = SymbolRegistry::new();
        clientscript::register(&source.file, &ids, &mut registry).unwrap();
        let original = source.compile(&registry, &format).unwrap().remove(0).1;
        let script = Script::decode(&original, &format).unwrap();
        let scripts = HashMap::from([(1, script)]);
        let signatures = decompile::signatures(&scripts);
        let text = decompile::decompile(
            &scripts[&1],
            1,
            &TestNames,
            &signatures,
            &HashMap::new(),
            &[],
            &registry,
        )
        .unwrap();
        assert!(!text.contains("@cs2"));
        let restored = Source::parse(&text, Path::new("virtual:restored")).unwrap();
        let bytes = restored.compile(&registry, &format).unwrap().remove(0).1;
        assert_eq!(original, bytes);
        for end in 0..original.len() {
            assert!(
                Script::decode(&original[..end], &format).is_err(),
                "Accepted truncated script at {end}"
            );
        }
    }
}

#[test]
fn component_first_calls_preserve_evaluation_order_and_original_bytes() {
    struct Names;
    impl decompile::Names for Names {
        fn name(&self, kind: &str, id: u32) -> String {
            if kind == "clientscript" && id == 2 {
                "[proc,pair]".into()
            } else {
                TestNames.name(kind, id)
            }
        }
    }
    let format = Format::parse("0=PushConstantInt\n3=PushConstantString\n21=Return\n33=PushIntLocal\n35=PushStringLocal\n40=GosubWithParams\n2101=if_setcolour\n2112=if_settext\n9001=read_text\n9002=read_component\n9003=format_text\n9004=consume\n").unwrap();
    let commands = [
        (
            "if_setcolour",
            2101,
            vec![Type::Component, Type::Colour],
            vec![],
            true,
        ),
        (
            "if_settext",
            2112,
            vec![Type::Component, Type::String],
            vec![],
            true,
        ),
        ("read_text", 9001, vec![], vec![Type::String], false),
        ("read_component", 9002, vec![], vec![Type::Component], false),
        (
            "format_text",
            9003,
            vec![Type::Int, Type::String],
            vec![Type::String],
            false,
        ),
        (
            "consume",
            9004,
            vec![Type::Int, Type::String],
            vec![],
            false,
        ),
    ]
    .into_iter()
    .map(
        |(name, opcode, params, returns, component_last)| clientscript::Command {
            name: name.into(),
            opcode,
            params,
            returns,
            component_last,
            kind: clientscript::CommandKind::Fixed,
        },
    )
    .collect::<Vec<_>>();
    for (body, expected, spilled) in [
        (
            "if_setcolour(123, $component0);",
            "if_setcolour($component0,",
            false,
        ),
        (
            "if_settext($string0, $component0);",
            "if_settext($component0, $string0)",
            false,
        ),
        (
            "if_settext(read_component, read_text);",
            "if_settext(__pop_int(), read_text)",
            true,
        ),
        (
            "if_settext(~pair());",
            "if_settext(__pop_int(), __pop_string())",
            true,
        ),
        (
            "consume(1, format_text(\"hello\", 2));",
            "format_text(2, __pop_string())",
            true,
        ),
    ] {
        let source = Source::parse(&format!("[proc,value](component $component0, string $string0)\n{body}\n[proc,pair]()(component,string)\nreturn(65538, \"text\");"), Path::new("old.cs2")).unwrap();
        let mut legacy = SymbolRegistry::new();
        for command in &commands {
            let mut params = command.params.clone();
            if command.component_last {
                params.rotate_left(1);
            }
            legacy.register_command(
                command.name.clone(),
                command.opcode.into(),
                params,
                command.returns.clone(),
            );
            legacy.set_command_behavior(&command.name, true, None, None);
        }
        clientscript::register(
            &source.file,
            &HashMap::from([("[proc,value]".into(), 1), ("[proc,pair]".into(), 2)]),
            &mut legacy,
        )
        .unwrap();
        let originals = source
            .file
            .scripts
            .iter()
            .map(|script| {
                let compiled = Compiler::new(&legacy).compile_script(script);
                (
                    compiled.id as u32,
                    clientscript::encode(&compiled, &format).unwrap(),
                )
            })
            .collect::<HashMap<_, _>>();
        let scripts = originals
            .iter()
            .map(|(&id, bytes)| (id, Script::decode(bytes, &format).unwrap()))
            .collect::<HashMap<_, _>>();
        let mut registry = legacy;
        for command in &commands {
            registry.register_command(
                command.name.clone(),
                command.opcode.into(),
                command.params.clone(),
                command.returns.clone(),
            );
            registry.set_command_behavior(&command.name, true, None, None);
            registry.set_component_first_command(&command.name, command.component_last);
        }
        let signatures = decompile::infer_signatures(
            &scripts,
            &[],
            &Names,
            &HashMap::new(),
            &commands,
            &mut registry,
        )
        .unwrap();
        if body == "if_settext(~pair());" {
            assert_eq!(signatures[&2].return_types, [Type::Component, Type::String]);
        }
        let text = decompile::decompile(
            &scripts[&1],
            1,
            &Names,
            &signatures,
            &HashMap::new(),
            &commands,
            &registry,
        )
        .unwrap();
        assert!(text.contains(expected), "{body}: {text}");
        assert_eq!(text.contains("__push("), spilled, "{body}: {text}");
        let rebuilt = Source::parse(&text, Path::new("canonical.cs2"))
            .unwrap()
            .compile(&registry, &format)
            .unwrap_or_else(|error| panic!("{body}: {text}\n{error}"))
            .remove(0)
            .1;
        assert_eq!(originals[&1], rebuilt, "{body}: {text}");
    }
}

#[test]
fn oc_find_string_first_signature_removes_spills_without_changing_bytes() {
    let format = Format::parse("0=PushConstantInt\n21=Return\n34=PopIntLocal\n35=PushStringLocal\n42=PushVarcInt\n47=PushVarcString\n4210=oc_find\n").unwrap();
    let commands = [clientscript::Command {
        name: "oc_find".into(),
        opcode: 4210,
        params: vec![Type::String, Type::Boolean],
        returns: vec![Type::Int],
        component_last: false,
        kind: clientscript::CommandKind::Fixed,
    }];
    for (query, tradable) in [
        ("$string0", "true"),
        ("%varcstr_1", "true"),
        ("%varcstr_1", "%varc_2"),
    ] {
        let compile = |body: &str, registry: &mut SymbolRegistry| {
            let source = Source::parse(
                &format!("[proc,value](string $string0)\n{body}\n"),
                Path::new("oc_find.cs2"),
            )
            .unwrap();
            clientscript::register(
                &source.file,
                &HashMap::from([("[proc,value]".into(), 1)]),
                registry,
            )
            .unwrap();
            source.compile(registry, &format).unwrap().remove(0).1
        };
        let mut registry = SymbolRegistry::new();
        registry.register_game_var("varcstr_1".into(), Type::String, 1, "varcstr".into());
        registry.register_game_var("varc_2".into(), Type::Boolean, 2, "varc".into());
        registry.register_command(
            "oc_find".into(),
            4210,
            vec![Type::Boolean, Type::String],
            vec![Type::Int],
        );
        registry.set_command_behavior("oc_find", true, None, None);
        let original = compile(
            &format!("__push({query});\ndef_int $int0 = oc_find({tradable}, __pop_string());"),
            &mut registry,
        );
        registry.register_command(
            "oc_find".into(),
            4210,
            commands[0].params.clone(),
            commands[0].returns.clone(),
        );
        registry.set_command_behavior("oc_find", true, None, None);
        let call = format!("oc_find({query}, {tradable})");
        let direct = compile(&format!("def_int $int0 = {call};"), &mut registry);
        assert_eq!(original, direct, "{call}");
        let scripts = HashMap::from([(1, Script::decode(&original, &format).unwrap())]);
        let signatures = decompile::infer_signatures(
            &scripts,
            &[],
            &TestNames,
            &HashMap::new(),
            &commands,
            &mut registry,
        )
        .unwrap();
        let text = decompile::decompile(
            &scripts[&1],
            1,
            &TestNames,
            &signatures,
            &HashMap::new(),
            &commands,
            &registry,
        )
        .unwrap();
        assert!(text.contains(&call), "{text}");
        assert!(
            !text.contains("__push(") && !text.contains("__pop_"),
            "{text}"
        );
        let rebuilt = Source::parse(&text, Path::new("rebuilt.cs2"))
            .unwrap()
            .compile(&registry, &format)
            .unwrap()
            .remove(0)
            .1;
        assert_eq!(original, rebuilt, "{text}");
    }
}

fn roundtrip_command_uses(source: &str) -> (Vec<Type>, String) {
    let format = Format::parse(
        "0=PushConstantInt\n6=Branch\n7=BranchNot\n21=Return\n33=PushIntLocal\n\
         86=BranchIfTrue\n87=BranchIfFalse\n9001=as_boolean\n9002=as_chatfilter\n\
         9003=as_intbool\n9004=as_integer\n9005=as_rgb\n9006=as_argb\n9007=as_rgb15\n\
         9008=as_hsl\n9009=as_hsl32\n9010=as_gray12\n9011=as_index\n",
    )
    .unwrap();
    let mut registry = SymbolRegistry::new();
    registry.register_constant("false".into(), Type::Int, Some(0), None);
    registry.register_constant("true".into(), Type::Int, Some(1), None);
    registry.register_constant("blue".into(), Type::Colour, Some(255), None);
    let commands = [
        ("as_boolean", 9001, Type::Boolean),
        ("as_chatfilter", 9002, Type::ChatFilter),
        ("as_intbool", 9003, Type::IntBool),
        ("as_integer", 9004, Type::Int),
        ("as_rgb", 9005, Type::Colour),
        ("as_argb", 9006, Type::Argb),
        ("as_rgb15", 9007, Type::Rgb15),
        ("as_hsl", 9008, Type::Hsl),
        ("as_hsl32", 9009, Type::Hsl32),
        ("as_gray12", 9010, Type::Gray12),
        ("as_index", 9011, Type::ColourIndex),
    ]
    .into_iter()
    .map(|(name, opcode, ty)| {
        registry.register_command(name.into(), opcode, vec![ty], vec![]);
        registry.set_command_behavior(name, true, None, None);
        clientscript::Command {
            name: name.into(),
            opcode: opcode as u16,
            params: vec![ty],
            returns: vec![],
            component_last: false,
            kind: clientscript::CommandKind::Fixed,
        }
    })
    .collect::<Vec<_>>();
    let source = Source::parse(source, Path::new("commands.cs2")).unwrap();
    clientscript::register(
        &source.file,
        &HashMap::from([("[proc,value]".into(), 1)]),
        &mut registry,
    )
    .unwrap();
    let original = source.compile(&registry, &format).unwrap().remove(0).1;
    let scripts = HashMap::from([(1, Script::decode(&original, &format).unwrap())]);
    let signatures = decompile::infer_signatures(
        &scripts,
        &[],
        &TestNames,
        &HashMap::new(),
        &commands,
        &mut registry,
    )
    .unwrap();
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &commands,
        &registry,
    )
    .unwrap();
    let rebuilt = Source::parse(&text, Path::new("restored.cs2"))
        .unwrap()
        .compile(&registry, &format)
        .unwrap_or_else(|error| panic!("{text}\n{error}"))
        .remove(0)
        .1;
    assert_eq!(original, rebuilt, "{text}");
    (signatures[&1].param_types.clone(), text)
}

#[test]
fn conflicting_chat_filter_uses_keep_numeric_storage() {
    let (params, _) = roundtrip_command_uses(
        "[proc,value](int $value)\nas_boolean($value);\nas_chatfilter($value);",
    );
    assert_eq!(params, [Type::Int]);
}

#[test]
fn an_integer_parameter_accepts_a_boolean_result() {
    let (params, text) = roundtrip_command_uses(
        "[proc,value](boolean $flag)(boolean)\nas_integer($flag);\nif ($flag = true) { return(true); }\nreturn($flag);",
    );
    assert_eq!(params, [Type::Boolean], "{text}");
    assert!(text.ends_with("return($boolean0);\n"), "{text}");
}

#[test]
fn only_integer_flags_use_boolean_constants() {
    let (params, text) = roundtrip_command_uses(
        "[proc,value](int $enabled, int $flag, int $count)\n\
         as_boolean(false);\nas_intbool(1);\nas_integer(1);\n\
         as_boolean($enabled);\nas_intbool($flag);\n\
         if ($enabled = 1) { return; }\n\
         if ($flag ! 0) { return; }\n\
         if ($count ! 0) { return; }\n",
    );
    assert_eq!(params, [Type::Boolean, Type::IntBool, Type::Int]);
    for expected in [
        "as_boolean(false)",
        "as_intbool(^true)",
        "as_integer(1)",
        "$boolean0 = true",
        "$intbool1 ! ^false",
        "$int2 ! 0",
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
}

#[test]
fn malformed_binary_reports_errors_without_panicking_or_unbounded_allocations() {
    let format =
        Format::parse("0=PushConstantInt\n21=Return\n51=Switch\n54=PushConstantLong\n").unwrap();
    let mut state = 1u32;
    for len in 0..512 {
        let bytes = (0..len)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect::<Vec<_>>();
        let _ = Script::decode(&bytes, &format);
    }
}

#[test]
fn switch_keys_can_identify_a_parameter_through_a_typed_return_slot() {
    let format = Format::parse(
        "0=PushConstantInt\n6=Branch\n7=BranchNot\n8=BranchEquals\n21=Return\n33=PushIntLocal\n\
         40=GosubWithParams\n51=Switch\n90=show\n91=pick\n",
    )
    .unwrap();
    let commands = clientscript::commands(
        &format,
        "[command,show](int $count, obj $item)\n[command,pick](enum $table)(obj)",
        Path::new("engine.cs2"),
    )
    .unwrap();
    let mut registry = SymbolRegistry::new();
    for cmd in &commands {
        registry.register_command(
            cmd.name.clone(),
            cmd.opcode.into(),
            cmd.params.clone(),
            cmd.returns.clone(),
        );
        registry.set_command_behavior(&cmd.name, true, None, None);
    }
    for id in [61, 72] {
        registry.register_entity_id(format!("enum_{id}"), Type::Enum, id);
    }
    for id in [17, 31, 49] {
        registry.register_entity_id(format!("obj_{id}"), Type::Obj, id);
    }
    let source = Source::parse(
        "[proc,value]\nshow(~clientscript_3(0, obj_17));\nshow(~clientscript_3(1, obj_31));\n\
         show(~clientscript_4(17));\nshow(1, ~clientscript_5(enum_61));\n\
         [proc,clientscript_3](int $mode, obj $item)(int, obj)\n\
         if ($mode = 0) {\n switch_obj ($item) {\n case obj_17 : return(3, obj_17);\n case obj_31 : return(5, obj_31);\n }\n\
         } else {\n switch_obj ($item) {\n case obj_17 : return(1, obj_49);\n case obj_31 : return(2, obj_17);\n }\n}\n\
         [proc,clientscript_4](int $key)(int, obj)\n\
         switch_int ($key) {\n case 17 : return(1, obj_17);\n case 31 : return(2, obj_49);\n }\n\
         [proc,clientscript_5](enum $e)(obj)\n\
         switch_enum ($e) {\n case enum_61 : return(~clientscript_6(enum_61));\n case enum_72 : return(~clientscript_6(enum_72));\n }\n\
         [proc,clientscript_6](enum $e)(obj)\nreturn(pick($e));\n",
        Path::new("lookup.cs2"),
    )
    .unwrap();
    let mut compiler = registry.clone();
    clientscript::register(&source.file, &test_ids(6), &mut compiler).unwrap();
    let original = source.compile(&compiler, &format).unwrap();
    let scripts = original
        .iter()
        .map(|(id, bytes)| (*id as u32, Script::decode(bytes, &format).unwrap()))
        .collect();
    let params = HashMap::new();
    let signatures =
        decompile::infer_signatures(&scripts, &[], &TestNames, &params, &commands, &mut registry)
            .unwrap();
    assert_eq!(signatures[&3].param_types, [Type::Int, Type::Obj]);
    assert_eq!(signatures[&4].param_types, [Type::Int]);
    assert_eq!(signatures[&5].param_types, [Type::Enum]);
    let render = |id| {
        decompile::decompile(
            &scripts[&id],
            id,
            &TestNames,
            &signatures,
            &params,
            &commands,
            &registry,
        )
        .unwrap()
    };
    let caller = render(1);
    assert!(caller.contains("~clientscript_3(0, obj_17)"), "{caller}");
    let text = render(3);
    assert_eq!(text.matches("switch_obj ($obj1)").count(), 2, "{text}");
    assert_eq!(text.matches("case obj_31 :").count(), 2, "{text}");
    let lookup = render(5);
    assert!(lookup.contains("switch_enum ($enum0)"), "{lookup}");
    assert!(caller.contains("~clientscript_5(enum_61)"), "{caller}");
    for (id, text) in [(1, caller), (3, text), (5, lookup)] {
        let restored = Source::parse(&text, Path::new("restore.cs2")).unwrap();
        let bytes = restored.compile(&registry, &format).unwrap().remove(0).1;
        assert_eq!(bytes, original.iter().find(|(i, _)| *i == id).unwrap().1);
    }
}

#[test]
fn empty_switches_and_an_empty_last_case_roundtrip() {
    let format =
        Format::parse("0=PushConstantInt\n1=PushIntLocal\n2=Switch\n3=Branch\n4=Return\n").unwrap();
    let source = Source::parse(
        "[proc,value](int $value)(int)\n\
         switch_int ($value) {\n}\n\
         switch_int ($value) {\n    case 1 :\n        return(1);\n    case 2 :\n}\n\
         return(0);\n",
        Path::new("virtual:input"),
    )
    .unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let original = source.compile(&registry, &format).unwrap().remove(0).1;
    let script = Script::decode(&original, &format).unwrap();
    assert_eq!(script.operations[2], runec::bytecode::Opcode::PushIntLocal);
    let scripts = HashMap::from([(1, script)]);
    let signatures = decompile::signatures(&scripts);
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &[],
        &registry,
    )
    .unwrap();
    assert!(!text.contains("__"), "{text}");
    let restored = Source::parse(&text, Path::new("virtual:restored")).unwrap();
    assert_eq!(
        original,
        restored.compile(&registry, &format).unwrap().remove(0).1
    );
}

#[test]
fn a_quoted_component_in_a_hook_keeps_the_arguments_after_it_in_place() {
    struct Names;
    impl decompile::Names for Names {
        fn name(&self, kind: &str, id: u32) -> String {
            TestNames.name(kind, id)
        }
        fn component_name(&self, _: u32, component: u32) -> String {
            format!("{component}_slot")
        }
    }
    let format =
        Format::parse("0=PushConstantInt\n3=PushConstantString\n21=Return\n33=PushIntLocal\n34=PopIntLocal\n1407=set_hook\n")
            .unwrap();
    let mut registry = SymbolRegistry::new();
    let params = vec![Type::ClientScript, Type::String];
    registry.register_command("set_hook".into(), 1407, params.clone(), vec![]);
    registry.set_command_behavior("set_hook", true, Some(false), None);
    registry.register_entity_id("interface_3:7_slot".into(), Type::Component, 3 << 16 | 7);
    let source = Source::parse(
        "[proc,value]\ndef_int $count = 5;\nset_hook(callback, interface_3:7_slot, $count, 9, \"Iii\");\n[clientscript,callback](int $a, int $b, int $c)\n",
        Path::new("hooks.cs2"),
    )
    .unwrap();
    clientscript::register(
        &source.file,
        &HashMap::from([
            ("[proc,value]".into(), 1),
            ("[clientscript,callback]".into(), 2),
        ]),
        &mut registry,
    )
    .unwrap();
    let original: HashMap<_, _> = source
        .compile(&registry, &format)
        .unwrap()
        .into_iter()
        .map(|(id, bytes)| (id as u32, bytes))
        .collect();
    let scripts = original
        .iter()
        .map(|(&id, bytes)| (id, Script::decode(bytes, &format).unwrap()))
        .collect();
    let commands = vec![clientscript::Command {
        opcode: 1407,
        name: "set_hook".into(),
        params,
        returns: vec![],
        component_last: false,
        kind: clientscript::CommandKind::Hook,
    }];
    let signatures = decompile::infer_signatures(
        &scripts,
        &[],
        &Names,
        &HashMap::new(),
        &commands,
        &mut registry,
    )
    .unwrap();
    assert_eq!(
        signatures[&2].param_types,
        vec![Type::Component, Type::Int, Type::Int]
    );
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &Names,
        &signatures,
        &HashMap::new(),
        &commands,
        &registry,
    )
    .unwrap();
    assert!(text.contains("def_int $int0 = 5;"), "{text}");
    assert_eq!(
        Source::parse(&text, Path::new("rebuilt.cs2"))
            .unwrap()
            .compile(&registry, &format)
            .unwrap()
            .remove(0)
            .1,
        original[&1]
    );
}

#[test]
fn a_format_without_bool_branches_compares_with_the_constant() {
    let format = Format::parse(
        "0=PushConstantInt\n1=PushIntLocal\n2=BranchEquals\n3=Branch\n4=Return\n5=BranchNot\n",
    )
    .unwrap();
    let source = Source::parse(
        "[proc,value](int $value)(int)\n\
         if ($value = 1) {\n    return(2);\n}\n\
         if ($value = 0 | $value = 1) {\n    return(3);\n}\n\
         return(0);\n",
        Path::new("virtual:input"),
    )
    .unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let original = source.compile(&registry, &format).unwrap().remove(0).1;
    let script = Script::decode(&original, &format).unwrap();
    assert!(
        !script.operations.contains(&Opcode::BranchIfTrue)
            && !script.operations.contains(&Opcode::BranchIfFalse),
        "{:?}",
        script.operations
    );
    let scripts = HashMap::from([(1, script)]);
    let signatures = decompile::signatures(&scripts);
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &[],
        &registry,
    )
    .unwrap();
    assert!(text.contains("if ($int0 = 1)"), "{text}");
    let restored = Source::parse(&text, Path::new("virtual:restored")).unwrap();
    assert_eq!(
        original,
        restored.compile(&registry, &format).unwrap().remove(0).1
    );
}

fn roundtrip_inferred(source: &str) -> (Vec<Type>, String) {
    let format = Format::parse(
        "0=PushConstantInt\n1=PushIntLocal\n2=BranchEquals\n3=Branch\n4=Return\n5=BranchIfTrue\n6=BranchIfFalse\n7=BranchNot\n8=PopIntLocal\n",
    )
    .unwrap();
    let source = Source::parse(source, Path::new("virtual:input")).unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let original = source.compile(&registry, &format).unwrap().remove(0).1;
    let mut registry = SymbolRegistry::new();
    let scripts = HashMap::from([(1, Script::decode(&original, &format).unwrap())]);
    let signatures = decompile::infer_signatures(
        &scripts,
        &[],
        &TestNames,
        &HashMap::new(),
        &[],
        &mut registry,
    )
    .unwrap();
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &[],
        &registry,
    )
    .unwrap();
    let restored = Source::parse(&text, Path::new("virtual:restored")).unwrap();
    assert_eq!(
        original,
        restored.compile(&registry, &format).unwrap().remove(0).1,
        "{text}"
    );
    (signatures[&1].return_types.clone(), text)
}

#[test]
fn integer_fallback_precedes_the_compiler_default() {
    let format = Format::parse("0=PushConstantInt\n21=Return\n").unwrap();
    let source = Source::parse("[proc,value]()(int)\nreturn(-1);", Path::new("value.cs2")).unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let bytes = source.compile(&registry, &format).unwrap().remove(0).1;
    let script = Script::decode(&bytes, &format).unwrap();
    assert_eq!(
        script.operations,
        [
            Opcode::PushConstantInt,
            Opcode::Return,
            Opcode::PushConstantInt,
            Opcode::Return
        ]
    );
    assert_eq!(script.int_operands[0], -1);
    assert_eq!(script.int_operands[2], 0);
}

#[test]
fn default_values_distinguish_integer_and_boolean_slots() {
    let (returns, text) = roundtrip_inferred("[proc,value]()(int, boolean)\nreturn(1, true);\n");
    assert_eq!(returns, [Type::Int, Type::Boolean]);
    assert_eq!(text, "[proc,value]()(int, boolean)\nreturn(1, true);\n");
}

#[test]
fn numeric_use_keeps_direct_colour_evidence_local() {
    let (params, text) = roundtrip_command_uses(
        "[proc,value](int $shade)(int)\nas_rgb($shade);\nas_integer($shade);\n\
         as_rgb(123456);\nas_integer(123456);\nreturn(123456);\n",
    );
    assert_eq!(params, [Type::Colour]);
    assert!(text.ends_with("return(123456);\n"), "{text}");
}

#[test]
fn packed_colours_keep_their_encoding_without_typing_unrelated_numbers() {
    let (params, text) = roundtrip_command_uses(
        "[proc,value](int $shade, int $slot)(int, int, int)\n\
         as_hsl($shade);\nas_index($slot);\nas_rgb(255);\nas_argb(-1);\nas_rgb15(255);\n\
         as_hsl(-2);\nas_hsl32(255);\nas_gray12(15);\nas_index(3);\n\
         as_rgb(4660);\nas_hsl(4660);\nreturn(4660, 15, 3);\n",
    );
    assert_eq!(params, [Type::Hsl, Type::ColourIndex]);
    assert_eq!(
        text,
        "[proc,value](hsl $hsl0, colourindex $colourindex1)(int, int, int)\n\
         as_hsl($hsl0);\nas_index($colourindex1);\nas_rgb(^blue);\nas_argb(0xffffffff);\nas_rgb15(0x00ff);\n\
         as_hsl(-2);\nas_hsl32(0x000000ff);\nas_gray12(0x00f);\nas_index(3);\n\
         as_rgb(0x001234);\nas_hsl(0x1234);\nreturn(4660, 15, 3);\n"
    );
}

#[test]
fn colour_evidence_applies_across_scripts_and_respects_numeric_uses() {
    let format = Format::parse(
        "0=PushConstantInt\n6=Branch\n8=BranchEquals\n21=Return\n33=PushIntLocal\n34=PopIntLocal\n\
         40=GosubWithParams\n91=count\n92=paint\n",
    )
    .unwrap();
    let commands = clientscript::commands(
        &format,
        "[command,count](int $number)\n[command,paint](colour $colour)",
        Path::new("engine.cs2"),
    )
    .unwrap();
    let mut registry = SymbolRegistry::new();
    for cmd in &commands {
        registry.register_command(
            cmd.name.clone(),
            cmd.opcode.into(),
            cmd.params.clone(),
            vec![],
        );
        registry.set_command_behavior(&cmd.name, true, None, None);
    }
    let source = Source::parse(
        "[proc,value]\npaint(~clientscript_3);\npaint(99);\ncount(99);\n\
         [proc,clientscript_3]()(int)\nreturn(1193046);\n\
         [proc,clientscript_4]()(int, int, int)\nreturn(1193046, 99, 987654);\n\
         [proc,clientscript_5](int $i)(int)\nif ($i = 1) { return(1193046); }\nreturn(987654);\n\
         [proc,clientscript_6](int $i)\ndef_int $value = 1193046;\npaint($i);\npaint($value);\n",
        Path::new("colours.cs2"),
    )
    .unwrap();
    clientscript::register(&source.file, &test_ids(6), &mut registry).unwrap();
    let scripts = source
        .compile(&registry, &format)
        .unwrap()
        .into_iter()
        .map(|(id, bytes)| (id as u32, Script::decode(&bytes, &format).unwrap()))
        .collect();
    let params = HashMap::new();
    let signatures =
        decompile::infer_signatures(&scripts, &[], &TestNames, &params, &commands, &mut registry)
            .unwrap();
    assert_eq!(signatures[&3].return_types, [Type::Colour]);
    assert_eq!(signatures[&5].return_types, [Type::Int]);
    assert_eq!(
        signatures[&4].return_types,
        [Type::Colour, Type::Int, Type::Int]
    );
    let render = |id| {
        decompile::decompile(
            &scripts[&id],
            id,
            &TestNames,
            &signatures,
            &params,
            &commands,
            &registry,
        )
        .unwrap()
    };
    let text = render(4);
    assert!(text.contains("(colour, int, int)\n"), "{text}");
    assert!(text.ends_with("return(0x123456, 99, 987654);\n"), "{text}");
    let text = render(6);
    assert!(text.contains("(colour $colour0)\n"), "{text}");
    assert!(text.contains("def_colour $colour1 = 0x123456;"), "{text}");
}

#[test]
fn uncalled_coordinate_returns_use_local_map_squares_without_source_signatures() {
    let format = Format::parse(
        "0=PushConstantInt\n6=Branch\n7=BranchNot\n8=BranchEquals\n21=Return\n33=PushIntLocal\n\
         90=visit\n91=count\n",
    )
    .unwrap();
    let commands = clientscript::commands(
        &format,
        "[command,visit](coord $tile)\n[command,count](int $value)",
        Path::new("engine.cs2"),
    )
    .unwrap();
    let mut registry = SymbolRegistry::new();
    for cmd in &commands {
        registry.register_command(
            cmd.name.clone(),
            cmd.opcode.into(),
            cmd.params.clone(),
            vec![],
        );
        registry.set_command_behavior(&cmd.name, true, None, None);
    }
    let source = Source::parse(
        "[proc,value](int $n)(int, coord)\nvisit(0_39_44_10_11);\n\
         if ($n = 1) { return(7, null); }\nreturn(9, 0_39_44_33_28);\n\
         [proc,clientscript_3]()(coord)\nreturn(0_39_44_33_28);\n\
         [proc,clientscript_4]()(coord)\nvisit(0_39_44_10_11);\nreturn(1_39_44_33_28);\n\
         [proc,clientscript_5](int $n)(coord)\nvisit(0_39_44_10_11);\n\
         if ($n = 1) { return(0_39_44_10_11); }\nreturn(0_40_44_10_11);\n\
         [proc,clientscript_6]()(int)\nvisit(0_39_44_10_11);\nreturn(41437980);\n\
         [proc,clientscript_7]()(coord)\nvisit(0_39_44_10_11);\nreturn(null);\n\
         [proc,clientscript_8]()(coord)\nvisit(0_39_44_10_11);\nreturn(0_39_44_10_11);\n\
         [proc,clientscript_9]()(coord)\nvisit(0_39_44_10_11);\ncount(41421595);\nreturn(0_39_44_32_27);\n\
         [proc,clientscript_10]()(coord)\nvisit(0_39_44_10_11);\nreturn(0_39_44_32_28);\n",
        Path::new("coords.cs2"),
    )
    .unwrap();
    registry.register_entity_id("other".into(), Type::Obj, 41421596);
    let mut compiler = registry.clone();
    clientscript::register(&source.file, &test_ids(10), &mut compiler).unwrap();
    let original = source.compile(&compiler, &format).unwrap();
    let scripts = original
        .iter()
        .map(|(id, bytes)| (*id as u32, Script::decode(bytes, &format).unwrap()))
        .collect();
    let params = HashMap::new();
    let signatures =
        decompile::infer_signatures(&scripts, &[], &TestNames, &params, &commands, &mut registry)
            .unwrap();
    assert_eq!(signatures[&1].return_types, [Type::Int, Type::Coord]);
    assert_eq!(signatures[&8].return_types, [Type::Coord]);
    for id in [3, 4, 5, 6, 7, 9, 10] {
        assert_eq!(signatures[&id].return_types, [Type::Int], "script {id}");
    }
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &params,
        &commands,
        &registry,
    )
    .unwrap();
    assert!(text.contains("return(7, null);"), "{text}");
    assert!(text.ends_with("return(9, 0_39_44_33_28);\n"), "{text}");
    let restored = Source::parse(&text, Path::new("restored.cs2")).unwrap();
    let bytes = original.iter().find(|(id, _)| *id == 1).unwrap();
    assert_eq!(bytes.1, restored.compile(&registry, &format).unwrap()[0].1);

    // A stale declaration with the same default cannot override the evidence.
    registry.register_script(
        "value".into(),
        "proc".into(),
        vec![Type::Int],
        vec![Type::Int, Type::Obj],
    );
    let inferred =
        decompile::infer_signatures(&scripts, &[], &TestNames, &params, &commands, &mut registry)
            .unwrap();
    assert_eq!(inferred[&1].return_types, [Type::Int, Type::Coord]);
}

#[test]
fn inference_ignores_preloaded_script_return_types() {
    let format = Format::parse("0=PushConstantInt\n21=Return\n").unwrap();
    let source = Source::parse(
        "[proc,value]()(coord, colour)\nreturn(0_39_44_33_28, 0x131414);",
        Path::new("value.cs2"),
    )
    .unwrap();
    let ids = HashMap::from([("[proc,value]".into(), 1)]);
    let mut registry = SymbolRegistry::new();
    clientscript::register(&source.file, &ids, &mut registry).unwrap();
    let bytes = source.compile(&registry, &format).unwrap().remove(0).1;
    let scripts = HashMap::from([(1, Script::decode(&bytes, &format).unwrap())]);
    let signatures = decompile::infer_signatures(
        &scripts,
        &[],
        &TestNames,
        &HashMap::new(),
        &[],
        &mut registry,
    )
    .unwrap();
    assert_eq!(signatures[&1].return_types, [Type::Int, Type::Int]);
    let text = decompile::decompile(
        &scripts[&1],
        1,
        &TestNames,
        &signatures,
        &HashMap::new(),
        &[],
        &registry,
    )
    .unwrap();
    assert!(text.ends_with("return(-1, 0);\n"), "{text}");
}

#[test]
fn boolean_evidence_flows_through_a_returned_local() {
    let (returns, text) = roundtrip_inferred(
        "[proc,value](int $v)(boolean)\ndef_boolean $flag = false;\nif ($v = 1) { $flag = true; }\nreturn($flag);\n",
    );
    assert_eq!(returns, [Type::Boolean]);
    assert!(text.contains("def_boolean $boolean1 = false;"), "{text}");
    assert!(text.ends_with("return($boolean1);\n"), "{text}");
}

#[test]
fn negative_fallback_stays_explicit() {
    let (returns, text) = roundtrip_inferred(
        "[proc,value](int $v)(int)\nif ($v = 1) {\n    return(5);\n}\nreturn(-1);\n",
    );
    assert_eq!(returns, vec![Type::Int]);
    assert!(text.ends_with("return(-1);\n"), "{text}");
}

#[test]
fn explicit_negative_fallback_keeps_integer_returns() {
    let (returns, text) = roundtrip_inferred(
        "[proc,value](int $v)(int, int)\nreturn(44405978, 1250324);\nreturn(-1, 0);\n",
    );
    assert_eq!(returns, vec![Type::Int, Type::Int]);
    assert!(
        text.ends_with("return(44405978, 1250324);\nreturn(-1, 0);\n"),
        "{text}"
    );
}

#[test]
fn a_written_end_before_the_default_one_stays() {
    let (_, text) = roundtrip_inferred(
        "[proc,value](int $v)(int, int)\nif ($v = 1) {\n    return($v, $v);\n}\nreturn(0, -1);\nreturn(0, 0);\n",
    );
    assert!(text.ends_with("return(0, -1);\nreturn(0, 0);\n"), "{text}");
}
