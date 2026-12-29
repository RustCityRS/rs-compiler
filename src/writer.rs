use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::bytecode::{CompiledScript, Instruction, Opcode, Operand};
use crate::opcodes::{self, is_large_operand};
use crate::types::Type;

// ── CS2 Neptune binary format constants ────────────────────────────────────

/// Compiler version written into the script.dat header.
const COMPILER_VERSION: i32 = 28;

/// Map a `Type` to its CS2 type-char byte (as used in ScriptVarType.ts).
fn type_to_char(t: Type) -> u8 {
    match t {
        Type::Int => b'i',
        Type::String => b's',
        Type::Boolean => b'1',
        Type::Coord => b'c',
        Type::Loc => b'l',
        Type::Npc => b'n',
        Type::Obj => b'o',
        Type::NamedObj => b'O',
        Type::PlayerUid => b'p',
        Type::NpcUid => b'u',
        Type::Seq => b'A',
        Type::Spotanim => b't',
        Type::Synth => b'P',
        Type::Stat => b'S',
        Type::Component => b'I',
        Type::Interface | Type::TopLevelInterface | Type::OverlayInterface => b'a',
        Type::Inv => b'v',
        Type::Enum => b'g',
        Type::Struct => b'J',
        Type::DbRow => 0xD0, // 'Ð' = 208
        Type::Category => b'y',
        Type::Varp => b'V',
        Type::NpcStat => 0xFE, // 'þ' = 254
        Type::IdKit => b'K',
        _ => b'i', // default to int for unknown/unrepresented types
    }
}

/// Encode a Rust string to RS2 single-byte encoding.
/// Maps Unicode characters to their RuneScript byte equivalents.
/// The RuneScript format uses the low byte of certain Unicode code points:
/// U+2019 (') → 0x19, U+2013 (–) → 0x13, etc.
fn encode_rs2_string(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if cp < 0x80 {
            out.push(cp as u8);
        } else if cp < 0x100 {
            // Latin-1 supplement: pass through as-is
            out.push(cp as u8);
        } else if (0x2010..=0x201F).contains(&cp) {
            // Typographic punctuation: use low byte
            // U+2013 (–) → 0x13, U+2014 (—) → 0x14
            // U+2018 (') → 0x18, U+2019 (') → 0x19
            // U+201C (") → 0x1C, U+201D (") → 0x1D
            out.push((cp & 0xFF) as u8);
        } else {
            // Other Unicode: use low byte as fallback
            out.push((cp & 0xFF) as u8);
        }
    }
    out
}

// ── Script binary encoder ───────────────────────────────────────────────────

struct ServerInstruction {
    opcode: u16,
    constant: Option<i32>,
    operand: Operand,
}

impl ServerInstruction {
    fn single(opcode: Opcode, operand: Operand) -> Self {
        Self {
            opcode: opcode as u16,
            constant: None,
            operand,
        }
    }

    fn fuse(value: i32, next: &Instruction) -> Option<Self> {
        let opcode = match (&next.opcode, &next.operand) {
            (Opcode::PushConstantInt, Operand::Int(_)) => opcodes::PUSH_CONSTANT_INT_PAIR,
            (Opcode::PopIntLocal, Operand::Int(_)) => opcodes::SET_INT_LOCAL,
            (Opcode::BranchNot, Operand::JumpTarget(_)) => opcodes::BRANCH_NOT_CONSTANT,
            (Opcode::BranchEquals, Operand::JumpTarget(_)) => opcodes::BRANCH_EQUALS_CONSTANT,
            (Opcode::BranchLessThan, Operand::JumpTarget(_)) => opcodes::BRANCH_LESS_THAN_CONSTANT,
            (Opcode::BranchGreaterThan, Operand::JumpTarget(_)) => {
                opcodes::BRANCH_GREATER_THAN_CONSTANT
            }
            (Opcode::BranchLessThanOrEquals, Operand::JumpTarget(_)) => {
                opcodes::BRANCH_LESS_THAN_OR_EQUALS_CONSTANT
            }
            (Opcode::BranchGreaterThanOrEquals, Operand::JumpTarget(_)) => {
                opcodes::BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT
            }
            _ => return None,
        };
        Some(Self {
            opcode,
            constant: Some(value),
            operand: next.operand.clone(),
        })
    }

    fn invert_branch(&mut self, target: usize) -> bool {
        self.opcode = match self.opcode {
            opcodes::BRANCH_EQUALS => opcodes::BRANCH_NOT,
            opcodes::BRANCH_NOT => opcodes::BRANCH_EQUALS,
            opcodes::BRANCH_LESS_THAN => opcodes::BRANCH_GREATER_THAN_OR_EQUALS,
            opcodes::BRANCH_GREATER_THAN_OR_EQUALS => opcodes::BRANCH_LESS_THAN,
            opcodes::BRANCH_GREATER_THAN => opcodes::BRANCH_LESS_THAN_OR_EQUALS,
            opcodes::BRANCH_LESS_THAN_OR_EQUALS => opcodes::BRANCH_GREATER_THAN,
            opcodes::BRANCH_EQUALS_CONSTANT => opcodes::BRANCH_NOT_CONSTANT,
            opcodes::BRANCH_NOT_CONSTANT => opcodes::BRANCH_EQUALS_CONSTANT,
            opcodes::BRANCH_LESS_THAN_CONSTANT => opcodes::BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT,
            opcodes::BRANCH_GREATER_THAN_OR_EQUALS_CONSTANT => opcodes::BRANCH_LESS_THAN_CONSTANT,
            opcodes::BRANCH_GREATER_THAN_CONSTANT => opcodes::BRANCH_LESS_THAN_OR_EQUALS_CONSTANT,
            opcodes::BRANCH_LESS_THAN_OR_EQUALS_CONSTANT => opcodes::BRANCH_GREATER_THAN_CONSTANT,
            _ => return false,
        };
        self.operand = Operand::JumpTarget(target);
        true
    }
}

fn join_literals(instructions: &[ServerInstruction], strings: &[Cow<'_, str>]) -> Option<String> {
    let mut joined = String::new();
    for instr in instructions {
        let (opcodes::PUSH_CONSTANT_STRING, Operand::Str(index)) = (instr.opcode, &instr.operand)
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

/// Encode a single script for the server, resolving all PCs after instruction selection.
///
/// ```text
///   [header]  scriptName\0 + sourceFilePath\0 + lookupKey(i32) +
///             paramTypeCount(u8) + paramTypes(u8[]) +
///             lineTableLen(u16) + lineTable(pc+line pairs)
///   [instrs]  opcode(u16) + operand (byte, i32, two i32s, or terminated string)
///   [trailer] instructions(i32) + intLocals(u16) + strLocals(u16) +
///             intArgs(u16) + strArgs(u16) + switches(u8) + tables...
///   [last2]   trailerLen(u16)
/// ```
pub fn encode_script(script: &CompiledScript) -> Vec<u8> {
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
            positions[index] = start;
            instructions.push(ServerInstruction::single(
                Opcode::PushConstantString,
                Operand::Str(strings.len() as u32),
            ));
            strings.push(Cow::Owned(joined));
            continue;
        }

        if pc > block_start {
            let previous = &mut instructions[pc - 1];
            if let (opcodes::PUSH_CONSTANT_INT, Operand::Int(value)) =
                (previous.opcode, &previous.operand)
                && let Some(pair) = ServerInstruction::fuse(*value, instr)
            {
                positions[index] = pc - 1;
                *previous = pair;
                continue;
            }

            // If the true path skips only this jump, let it fall through instead.
            if let (Opcode::Branch, Operand::JumpTarget(otherwise)) = (instr.opcode, &instr.operand)
                && let Operand::JumpTarget(body) = previous.operand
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
            instructions.push(ServerInstruction {
                opcode: opcodes::BRANCH_EQUALS_CONSTANT,
                constant: Some(i32::from(instr.opcode == Opcode::BranchIfTrue)),
                operand: instr.operand.clone(),
            });
        } else {
            instructions.push(ServerInstruction::single(
                instr.opcode,
                instr.operand.clone(),
            ));
        }
    }
    positions.push(instructions.len());
    let relative = |target: usize, pc: usize| positions[target] as i32 - pc as i32 - 1;

    let mut buf: Vec<u8> = Vec::new();

    // Header: scriptName\0
    buf.extend_from_slice(script.name.as_bytes());
    buf.push(0);

    // sourceFilePath\0
    buf.extend_from_slice(script.source_path.as_bytes());
    buf.push(0);

    // lookupKey: -1 for non-entity scripts, or hash-based key for entity scripts
    buf.extend_from_slice(&script.lookup_key.to_be_bytes());

    // parameterTypeCount + parameterTypes
    // The Java compiler only writes param types for debugproc scripts;
    // all other triggers write 0 here.
    if script.trigger == "debugproc" {
        buf.push(script.param_types.len() as u8);
        for &pt in &script.param_types {
            buf.push(type_to_char(pt));
        }
    } else {
        buf.push(0);
    }

    // lineNumberTableLength = count of (pc, line) entries
    buf.extend_from_slice(&(line_table.len() as u16).to_be_bytes());
    for (pc, line) in &line_table {
        buf.extend_from_slice(&pc.to_be_bytes());
        buf.extend_from_slice(&line.to_be_bytes());
    }

    // ── instructions ──────────────────────────────────────────────────────
    let mut switches = Vec::new();
    for (pc, instr) in instructions.iter().enumerate() {
        if instr.opcode == Opcode::Command as u16 {
            let packed = match instr.operand {
                Operand::Int(value) => value,
                _ => 0,
            };
            buf.extend_from_slice(&(packed as u16).to_be_bytes());
            buf.push((packed >> 16) as u8);
            continue;
        }
        buf.extend_from_slice(&instr.opcode.to_be_bytes());
        if let Some(constant) = instr.constant {
            buf.extend_from_slice(&constant.to_be_bytes());
        }
        let operand = match instr.operand {
            Operand::None => 0,
            Operand::Int(value) => value,
            Operand::Long(value) => value as i32,
            Operand::Str(index) => {
                buf.extend(encode_rs2_string(&strings[index as usize]));
                buf.push(0);
                continue;
            }
            Operand::JumpTarget(target) => relative(target, pc),
            Operand::SwitchTable(index) => {
                switches.push((pc, &script.switch_tables[index as usize]));
                (switches.len() - 1) as i32
            }
            Operand::StringCount(count) => count as i32,
            Operand::ArrayDef(id, ty) => (id << 16) | i32::from(ty),
        };
        if instr.constant.is_some() || is_large_operand(instr.opcode) {
            buf.extend_from_slice(&operand.to_be_bytes());
        } else {
            buf.push(operand as u8);
        }
    }

    let trailer_start = buf.len();

    // _instructions (instruction count)
    buf.extend_from_slice(&(instructions.len() as i32).to_be_bytes());

    // intLocalCount, stringLocalCount
    buf.extend_from_slice(&script.int_local_count.to_be_bytes());
    buf.extend_from_slice(&script.string_local_count.to_be_bytes());

    // intArgCount, stringArgCount
    buf.extend_from_slice(&script.int_arg_count.to_be_bytes());
    buf.extend_from_slice(&script.string_arg_count.to_be_bytes());

    // switches byte + switch tables
    buf.push(switches.len() as u8);
    for (pc, table) in switches {
        buf.extend_from_slice(&(table.len() as u16).to_be_bytes());
        for &(key, target) in table.iter() {
            buf.extend_from_slice(&key.to_be_bytes());
            buf.extend_from_slice(&relative(target, pc).to_be_bytes());
        }
    }

    // trailerLen = switch count byte + switch table data (matching TS: switchOffset + 1)
    let switch_section_len = buf.len() - trailer_start - 12; // 12 = instrs(4) + locals/params(8)
    buf.extend_from_slice(&(switch_section_len as u16).to_be_bytes());

    buf
}

// ── PackedWriter: writes script.dat + script.idx ───────────────────────────

/// Encode the server container without accessing storage. Each entry is a
/// script ID slot; supply an empty vector for missing IDs.
pub fn encode_bundle(encoded: &[Vec<u8>]) -> (Vec<u8>, Vec<u8>) {
    let slot_count = encoded.len();

    let mut dat: Vec<u8> = Vec::new();
    dat.extend_from_slice(&(slot_count as u32).to_be_bytes());
    dat.extend_from_slice(&COMPILER_VERSION.to_be_bytes());
    for bytes in encoded {
        dat.extend_from_slice(bytes);
    }

    let mut idx: Vec<u8> = Vec::new();
    idx.extend_from_slice(&(slot_count as u32).to_be_bytes());
    for bytes in encoded {
        idx.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    }

    (dat, idx)
}

/// Writes compiled scripts to script.dat and script.idx in the output directory.
pub struct ScriptWriter {
    output_dir: String,
}

impl ScriptWriter {
    pub fn new(output_dir: String) -> Self {
        ScriptWriter { output_dir }
    }

    /// Write all compiled scripts to script.dat and script.idx.
    ///
    /// File layout is **sparse by script.id**: the idx has one entry per
    /// slot from 0..max_id; slots without a compiled script write length
    /// 0 and contribute no bytes to the dat. The loader (`rs-engine`)
    /// mirrors this — empty-length slots become no-op Script stubs so
    /// the script at array-index N matches compile-time id N.
    ///
    /// Packing contiguously (old behaviour) misaligned runtime array
    /// indices with compile-time ids, so bytecode `GOSUB 2405` (intended
    /// `chatnpc_page`) resolved to `chatnpc` at runtime — infinite
    /// recursion.
    pub fn write_all(&self, scripts: &[CompiledScript]) -> io::Result<()> {
        fs::create_dir_all(&self.output_dir)?;

        // Max id determines the sparse slot count. Scripts with id < 0
        // are stray (unresolved) and would collide at slot 0 — drop them
        // explicitly rather than let them mask a valid id.
        let max_id = scripts.iter().map(|s| s.id).max().unwrap_or(-1);
        let slot_count = if max_id < 0 { 0 } else { (max_id + 1) as usize };

        // Index scripts by id. Later writes at the same id overwrite
        // earlier ones (matches Java compiler's last-wins behaviour when
        // two declarations share an id — typically a compile-time bug,
        // but we preserve the shape).
        let mut by_id: Vec<Option<&CompiledScript>> = vec![None; slot_count];
        for s in scripts {
            if s.id >= 0 && (s.id as usize) < slot_count {
                by_id[s.id as usize] = Some(s);
            }
        }

        // Encode each occupied slot once. Empty slots emit zero bytes.
        // Encoding is independent per slot, so fan it out across threads.
        let encoded: Vec<Vec<u8>> =
            crate::parallel_map(&by_id, |opt| opt.map(encode_script).unwrap_or_default());

        self.write_encoded(&encoded)
    }

    /// Write `script.dat` + `script.idx` from pre-encoded per-slot byte blobs
    /// (`encoded[slot]` is that script's bytes; empty for unused slots). Lets the
    /// streaming recompile path produce output without ever holding the full
    /// `Vec<CompiledScript>` — it encodes each script as it re-compiles, places
    /// the bytes by id, then calls this. Byte-identical to `write_all`.
    pub fn write_encoded(&self, encoded: &[Vec<u8>]) -> io::Result<()> {
        fs::create_dir_all(&self.output_dir)?;
        let slot_count = encoded.len();

        let dat_path = Path::new(&self.output_dir).join("script.dat");
        {
            // Stream the dat to disk so we never hold a second full copy of the
            // output (encoded blobs + a concatenated buffer). Byte-identical.
            use std::io::Write;
            let mut dat = io::BufWriter::new(fs::File::create(&dat_path)?);
            dat.write_all(&(slot_count as u32).to_be_bytes())?;
            dat.write_all(&COMPILER_VERSION.to_be_bytes())?;
            for bytes in encoded {
                dat.write_all(bytes)?;
            }
            dat.flush()?;
        }

        let idx_path = Path::new(&self.output_dir).join("script.idx");
        {
            let mut idx: Vec<u8> = Vec::new();
            idx.extend_from_slice(&(slot_count as u32).to_be_bytes());
            for bytes in encoded {
                idx.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            }
            fs::write(&idx_path, idx)?;
        }

        Ok(())
    }

    /// Build `script.dat` + `script.idx` bytes in memory from pre-encoded per-slot
    /// blobs — the in-memory counterpart of [`ScriptWriter::write_encoded`], used
    /// by the recompile pipeline's in-memory entry point. Uses the identical
    /// header + sparse-by-id layout, so it is byte-for-byte equal to `build_all`
    /// for the same scripts.
    pub fn build_encoded(&self, encoded: &[Vec<u8>]) -> (Vec<u8>, Vec<u8>) {
        encode_bundle(encoded)
    }

    pub fn build_all(&self, scripts: &[CompiledScript]) -> io::Result<(Vec<u8>, Vec<u8>)> {
        // Max id determines the sparse slot count. Scripts with id < 0
        // are stray (unresolved) and would collide at slot 0 — drop them
        // explicitly rather than let them mask a valid id.
        let max_id = scripts.iter().map(|s| s.id).max().unwrap_or(-1);
        let slot_count = if max_id < 0 { 0 } else { (max_id + 1) as usize };

        // Index scripts by id. Later writes at the same id overwrite
        // earlier ones (matches Java compiler's last-wins behaviour when
        // two declarations share an id — typically a compile-time bug,
        // but we preserve the shape).
        let mut by_id: Vec<Option<&CompiledScript>> = vec![None; slot_count];
        for s in scripts {
            if s.id >= 0 && (s.id as usize) < slot_count {
                by_id[s.id as usize] = Some(s);
            }
        }

        // Encode each occupied slot once. Empty slots emit zero bytes.
        // Encoding is independent per slot, so fan it out across threads.
        let encoded: Vec<Vec<u8>> =
            crate::parallel_map(&by_id, |opt| opt.map(encode_script).unwrap_or_default());

        let mut dat: Vec<u8> = Vec::new();
        dat.extend_from_slice(&(slot_count as u32).to_be_bytes());
        dat.extend_from_slice(&COMPILER_VERSION.to_be_bytes());
        for bytes in &encoded {
            dat.extend_from_slice(bytes);
        }

        let mut idx: Vec<u8> = Vec::new();
        idx.extend_from_slice(&(slot_count as u32).to_be_bytes());
        for bytes in &encoded {
            idx.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        }

        // // Build script.dat
        // let dat_path = Path::new(&self.output_dir).join("script.dat");
        // {
        //     let mut dat: Vec<u8> = Vec::new();
        //     // Header: count (u32) + version (i32)
        //     dat.extend_from_slice(&(slot_count as u32).to_be_bytes());
        //     dat.extend_from_slice(&COMPILER_VERSION.to_be_bytes());
        //     for bytes in &encoded {
        //         dat.extend_from_slice(bytes);
        //     }
        //     fs::write(&dat_path, dat)?;
        // }
        //
        // // Build script.idx
        // let idx_path = Path::new(&self.output_dir).join("script.idx");
        // {
        //     let mut idx: Vec<u8> = Vec::new();
        //     idx.extend_from_slice(&(slot_count as u32).to_be_bytes());
        //     for bytes in &encoded {
        //         idx.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        //     }
        //     fs::write(&idx_path, idx)?;
        // }

        Ok((dat, idx))
    }
}

// ── PackBuffer (in-memory, for testing) ────────────────────────────────────

pub struct PackBuffer {
    pub scripts: HashMap<String, Vec<u8>>,
}

impl Default for PackBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl PackBuffer {
    pub fn new() -> Self {
        PackBuffer {
            scripts: HashMap::new(),
        }
    }

    pub fn add_script(&mut self, script: &CompiledScript) {
        let bytes = encode_script(script);
        self.scripts.insert(script.name.clone(), bytes);
    }
}
