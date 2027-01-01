//! Server instruction selection, shared by binary output and bytecode inspection.
use crate::bytecode::{CompiledScript, Instruction, Opcode, Operand};
use crate::opcodes;
use std::borrow::Cow;

pub(crate) struct ServerCode<'a> {
    pub instructions: Vec<ServerInstruction>,
    pub strings: Vec<Cow<'a, str>>,
    /// Original instruction index to emitted PC, including the end of the script.
    pub positions: Vec<usize>,
    pub line_table: Vec<(i32, i32)>,
}

#[derive(Debug, Clone, Copy)]
#[repr(u16)]
pub(crate) enum PairOpcode {
    PushConstantIntPair = opcodes::PUSH_CONSTANT_INT_PAIR,
    SetIntLocal = opcodes::SET_INT_LOCAL,
    BranchNotConstant = opcodes::BRANCH_NOT_CONSTANT,
    BranchEqualsConstant = opcodes::BRANCH_EQUALS_CONSTANT,
    BranchLessThanConstant = opcodes::BRANCH_LESS_THAN_CONSTANT,
    BranchGreaterThanConstant = opcodes::BRANCH_GREATER_THAN_CONSTANT,
    BranchLessThanOrEqualsConstant = opcodes::BRANCH_LESS_THAN_OR_EQUALS_CONSTANT,
    BranchGreaterThanOrEqualsConstant = opcodes::BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT,
}

pub(crate) enum ServerInstruction {
    Single(Instruction),
    Pair(PairOpcode, i32, Operand),
}

impl ServerInstruction {
    fn fuse(value: i32, next: &Instruction) -> Option<Self> {
        use PairOpcode::*;
        let opcode = match (&next.opcode, &next.operand) {
            (Opcode::PushConstantInt, Operand::Int(_)) => PushConstantIntPair,
            (Opcode::PopIntLocal, Operand::Int(_)) => SetIntLocal,
            (Opcode::BranchNot, Operand::JumpTarget(_)) => BranchNotConstant,
            (Opcode::BranchEquals, Operand::JumpTarget(_)) => BranchEqualsConstant,
            (Opcode::BranchLessThan, Operand::JumpTarget(_)) => BranchLessThanConstant,
            (Opcode::BranchGreaterThan, Operand::JumpTarget(_)) => BranchGreaterThanConstant,
            (Opcode::BranchLessThanOrEquals, Operand::JumpTarget(_)) => {
                BranchLessThanOrEqualsConstant
            }
            (Opcode::BranchGreaterThanOrEquals, Operand::JumpTarget(_)) => {
                BranchGreaterThanOrEqualsConstant
            }
            _ => return None,
        };
        Some(Self::Pair(opcode, value, next.operand.clone()))
    }

    fn invert_branch(&mut self, target: usize) -> bool {
        use PairOpcode::*;
        let dest = Operand::JumpTarget(target);
        *self = match self {
            Self::Single(instr) => {
                let opcode = match instr.opcode {
                    Opcode::BranchEquals => Opcode::BranchNot,
                    Opcode::BranchNot => Opcode::BranchEquals,
                    Opcode::BranchLessThan => Opcode::BranchGreaterThanOrEquals,
                    Opcode::BranchGreaterThanOrEquals => Opcode::BranchLessThan,
                    Opcode::BranchGreaterThan => Opcode::BranchLessThanOrEquals,
                    Opcode::BranchLessThanOrEquals => Opcode::BranchGreaterThan,
                    _ => return false,
                };
                Self::Single(Instruction::new(opcode, dest))
            }
            Self::Pair(opcode, value, _) => {
                let inverse = match opcode {
                    BranchEqualsConstant => BranchNotConstant,
                    BranchNotConstant => BranchEqualsConstant,
                    BranchLessThanConstant => BranchGreaterThanOrEqualsConstant,
                    BranchGreaterThanOrEqualsConstant => BranchLessThanConstant,
                    BranchGreaterThanConstant => BranchLessThanOrEqualsConstant,
                    BranchLessThanOrEqualsConstant => BranchGreaterThanConstant,
                    _ => return false,
                };
                Self::Pair(inverse, *value, dest)
            }
        };
        true
    }

    pub fn operand(&self) -> &Operand {
        match self {
            Self::Single(instr) => &instr.operand,
            Self::Pair(_, _, operand) => operand,
        }
    }
}

fn join_literals(instructions: &[ServerInstruction], strings: &[Cow<'_, str>]) -> Option<String> {
    let mut joined = String::new();
    for instr in instructions {
        let ServerInstruction::Single(Instruction {
            opcode: Opcode::PushConstantString,
            operand: Operand::Str(index),
        }) = instr
        else {
            return None;
        };
        joined.push_str(&strings[*index as usize]);
    }
    Some(joined)
}

fn jump_targets(script: &CompiledScript) -> Vec<bool> {
    let mut targets = vec![false; script.instructions.len() + 1];
    for instr in &script.instructions {
        if let Operand::JumpTarget(target) = instr.operand {
            targets[target] = true;
        }
    }
    for &(_, target) in script.switch_tables.iter().flatten() {
        targets[target] = true;
    }
    targets
}

pub(crate) fn select_server(script: &CompiledScript) -> ServerCode<'_> {
    use ServerInstruction::{Pair, Single};
    let targets = jump_targets(script);
    let mut instructions: Vec<ServerInstruction> = Vec::with_capacity(script.instructions.len());
    let mut strings: Vec<_> = script
        .strings
        .iter()
        .map(|s| Cow::Borrowed(s.as_ref()))
        .collect();
    let mut positions = Vec::with_capacity(script.instructions.len() + 1);
    let mut line_table: Vec<(i32, i32)> = Vec::new();

    // Never combine across an entry point or a source-line change.
    let mut block_start = 0;
    for (index, instr) in script.instructions.iter().enumerate() {
        let pc = instructions.len();
        positions.push(pc);
        if targets[index] {
            block_start = pc;
        }
        if instr.opcode == Opcode::LineNumber {
            let Operand::Int(line) = instr.operand else {
                continue;
            };
            match line_table.last_mut() {
                Some((last_pc, last_line)) if *last_pc == pc as i32 => *last_line = line,
                Some((_, last_line)) if *last_line == line => continue,
                _ => line_table.push((pc as i32, line)),
            }
            block_start = pc;
            continue;
        }

        if let (Opcode::JoinString, Operand::StringCount(count)) = (instr.opcode, &instr.operand)
            && *count >= 2
            && let Some(start) = pc.checked_sub(*count as usize)
            && start >= block_start
            && let Some(joined) = join_literals(&instructions[start..], &strings)
        {
            instructions.truncate(start);
            // Every input, including earlier folds, now belongs to the same PC.
            for pos in positions.iter_mut().rev().take_while(|pos| **pos > start) {
                *pos = start;
            }
            instructions.push(Single(Instruction::new(
                Opcode::PushConstantString,
                Operand::Str(strings.len() as u32),
            )));
            strings.push(Cow::Owned(joined));
            continue;
        }

        if pc > block_start {
            let previous = &mut instructions[pc - 1];
            if let Single(Instruction {
                opcode: Opcode::PushConstantInt,
                operand: Operand::Int(value),
            }) = previous
                && let Some(pair) = ServerInstruction::fuse(*value, instr)
            {
                positions[index] = pc - 1;
                *previous = pair;
                continue;
            }

            // If the true path skips only this jump, let it fall through instead.
            if let (Opcode::Branch, Operand::JumpTarget(otherwise)) = (instr.opcode, &instr.operand)
                && let Operand::JumpTarget(body) = *previous.operand()
                && script
                    .instructions
                    .get(index + 1..body)
                    .is_some_and(|gap| gap.iter().all(|i| i.opcode == Opcode::LineNumber))
                && previous.invert_branch(*otherwise)
            {
                positions[index] = pc - 1;
                continue;
            }
        }

        if matches!(instr.opcode, Opcode::BranchIfTrue | Opcode::BranchIfFalse) {
            instructions.push(Pair(
                PairOpcode::BranchEqualsConstant,
                i32::from(instr.opcode == Opcode::BranchIfTrue),
                instr.operand.clone(),
            ));
        } else {
            instructions.push(Single(instr.clone()));
        }
    }
    positions.push(instructions.len());
    ServerCode {
        instructions,
        strings,
        positions,
        line_table,
    }
}
