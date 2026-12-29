use runec::bytecode::{CompiledScript, Instruction, Opcode, Operand};
use runec::clientscript::{self, decode::Script, format::Format};
use runec::compiler::Compiler;
use runec::opcodes::*;
use runec::symbol::SymbolRegistry;
use runec::writer::encode_script;
use std::path::Path;

// These fixtures use only instructions with full-width integer operands.
fn check(script: &CompiledScript, lines: &[(i32, i32)], code: &[(u16, &[i32])]) {
    let bytes = encode_script(script);
    // Skip the two terminated names, lookup key and empty parameter list.
    let start = script.name.len() + script.source_path.len() + 7;
    let mut expected = Vec::new();
    expected.extend((lines.len() as u16).to_be_bytes());
    for (pc, line) in lines {
        expected.extend(pc.to_be_bytes());
        expected.extend(line.to_be_bytes());
    }
    for &(opcode, operands) in code {
        expected.extend(opcode.to_be_bytes());
        for operand in operands {
            expected.extend(operand.to_be_bytes());
        }
    }
    expected.extend((code.len() as i32).to_be_bytes());
    assert_eq!(
        &bytes[start..start + expected.len()],
        expected,
        "{}",
        script.source_path
    );
}

#[test]
fn shared_code_combines_pushes_and_stores_only_in_server_output() {
    let mut script = CompiledScript::new("test".into(), 0);
    script.int_local_count = 301;
    script.push(Instruction::push_int(i32::MIN));
    script.push(Instruction::push_int(i32::MAX));
    script.push(Instruction::push_int(-42));
    script.push(Instruction::pop_int_local(300));
    for path in ["test.rs2", "test.ls2", "test.gs2", "unsaved:test"] {
        script.source_path = path.into();
        check(
            &script,
            &[],
            &[
                (PUSH_CONSTANT_INT_PAIR, &[i32::MIN, i32::MAX]),
                (SET_INT_LOCAL, &[-42, 300]),
            ],
        );
    }
    let format = Format::parse("0=PushConstantInt\n34=PopIntLocal\n").unwrap();
    for path in ["test.cs2", "test.gs2", "unsaved:test"] {
        script.source_path = path.into();
        let bytes = clientscript::encode(&script, &format).unwrap();
        let client = Script::decode(&bytes, &format).unwrap();
        assert_eq!(
            client.operations,
            [
                Opcode::PushConstantInt,
                Opcode::PushConstantInt,
                Opcode::PushConstantInt,
                Opcode::PopIntLocal
            ]
        );
        assert_eq!(client.int_operands, [i32::MIN, i32::MAX, -42, 300]);
    }
}

#[test]
fn constant_comparisons_branch_relative_to_the_next_instruction() {
    for (branch, opcode) in [
        (Instruction::branch_not(0), BRANCH_NOT_CONSTANT),
        (Instruction::branch_equals(0), BRANCH_EQUALS_CONSTANT),
        (Instruction::branch_less_than(0), BRANCH_LESS_THAN_CONSTANT),
        (
            Instruction::branch_greater_than(0),
            BRANCH_GREATER_THAN_CONSTANT,
        ),
        (
            Instruction::branch_less_than_or_equals(0),
            BRANCH_LESS_THAN_OR_EQUALS_CONSTANT,
        ),
        (
            Instruction::branch_greater_than_or_equals(0),
            BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT,
        ),
    ] {
        let mut script = CompiledScript::new("test".into(), 0);
        script.source_path = "test.rs2".into();
        script.int_local_count = 1;
        script.push(Instruction::push_int_local(0));
        script.push(Instruction::push_int(i32::MIN));
        script.push(branch);
        check(
            &script,
            &[],
            &[(PUSH_INT_LOCAL, &[0]), (opcode, &[i32::MIN, -2])],
        );
    }
}

#[test]
fn lines_and_jump_targets_keep_their_own_instruction_after_fusion() {
    let mut script = CompiledScript::new("test".into(), 0);
    script.source_path = "test.rs2".into();
    script.int_local_count = 1;
    script.switch_tables.push(Box::new([(7, 13)]));
    script.instructions = vec![
        Instruction::push_int_local(0),
        Instruction::push_int_local(0),
        Instruction::push_int(1),
        Instruction::branch_equals(15),
        Instruction::push_int_local(0),
        Instruction::new(Opcode::Switch, Operand::SwitchTable(0)),
        Instruction::pop_int_local(0),
        Instruction::push_int(3),
        Instruction::pop_int_local(0),
        Instruction::push_int(4),
        Instruction::new(Opcode::LineNumber, Operand::Int(23)),
        Instruction::pop_int_local(0),
        Instruction::push_int(5),
        Instruction::pop_int_local(0), // switch target
        Instruction::push_int(6),
        Instruction::pop_int_local(0), // branch target
        Instruction::jump(0),
    ];
    check(
        &script,
        &[(8, 23)],
        &[
            (PUSH_INT_LOCAL, &[0]),
            (PUSH_INT_LOCAL, &[0]),
            (BRANCH_EQUALS_CONSTANT, &[1, 9]),
            (PUSH_INT_LOCAL, &[0]),
            (SWITCH, &[0]),
            (POP_INT_LOCAL, &[0]),
            (SET_INT_LOCAL, &[3, 0]),
            (PUSH_CONSTANT_INT, &[4]),
            (POP_INT_LOCAL, &[0]),
            (PUSH_CONSTANT_INT, &[5]),
            (POP_INT_LOCAL, &[0]),
            (PUSH_CONSTANT_INT, &[6]),
            (POP_INT_LOCAL, &[0]),
            (BRANCH, &[-14]),
        ],
    );
    // Case 7 goes from PC 4 to PC 10, five instructions past the switch.
    assert!(encode_script(&script).ends_with(&[1, 0, 1, 0, 0, 0, 7, 0, 0, 0, 5, 0, 11]));
}

#[test]
fn dialogue_prefix_and_literal_text_become_one_string_push() {
    let file = clientscript::parse(
        "[proc,greeting]()(string)\nreturn(\"<p,neutral>Hello.\");",
        Path::new("greeting.rs2"),
    )
    .unwrap();
    let script = Compiler::new(&SymbolRegistry::new()).compile_script(&file.scripts[0]);
    let bytes = encode_script(&script);
    let greeting = b"\x00\x03<p,neutral>Hello.\0\x00\x15"; // push string, return
    assert!(bytes.windows(greeting.len()).any(|w| w == greeting));
}

#[test]
fn mixed_joins_and_joins_with_a_line_or_branch_inside_stay_intact() {
    let mut script = CompiledScript::new("test".into(), 0);
    script.string_local_count = 1;
    script.push(Instruction::new(Opcode::LineNumber, Operand::Int(11)));
    script.push_string("Hello, ".into());
    script.push(Instruction::push_string_local(0));
    script.push(Instruction::join_string(2));
    script.push_string("a".into());
    script.push(Instruction::new(Opcode::LineNumber, Operand::Int(12)));
    script.push_string("b".into());
    script.push(Instruction::join_string(2));
    script.push_string("c".into());
    script.push_string("d".into());
    script.push(Instruction::join_string(2));
    script.push(Instruction::jump(9)); // enter at the second push

    let bytes = encode_script(&script);
    let join = [0, JOIN_STRING as u8, 0, 0, 0, 2];
    assert_eq!(bytes.windows(join.len()).filter(|w| *w == join).count(), 3);
}

#[test]
fn inverted_branches_relocate_both_directions_and_keep_targeted_jumps() {
    let mut script = CompiledScript::new("test".into(), 0);
    script.int_local_count = 2;
    script.switch_tables.push(Box::new([(7, 10)]));
    script.instructions = vec![
        Instruction::push_int_local(0),
        Instruction::push_int(8),
        Instruction::branch_less_than(4),
        Instruction::jump(8),
        Instruction::push_int_local(0),
        Instruction::push_int_local(1),
        Instruction::branch_not(8),
        Instruction::jump(0),
        Instruction::new(Opcode::Switch, Operand::SwitchTable(0)),
        Instruction::branch_equals(11),
        Instruction::jump(0), // switch target
        Instruction::new(Opcode::LineNumber, Operand::Int(22)),
        Instruction::branch_less_than(15),
        Instruction::new(Opcode::LineNumber, Operand::Int(23)),
        Instruction::jump(0), // separate source line
    ];
    check(
        &script,
        &[(8, 22), (9, 23)],
        &[
            (PUSH_INT_LOCAL, &[0]),
            (BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT, &[8, 3]),
            (PUSH_INT_LOCAL, &[0]),
            (PUSH_INT_LOCAL, &[1]),
            (BRANCH_EQUALS, &[-5]),
            (SWITCH, &[0]),
            (BRANCH_EQUALS, &[1]),
            (BRANCH, &[-8]),
            (BRANCH_LESS_THAN, &[1]),
            (BRANCH, &[-10]),
        ],
    );
}
