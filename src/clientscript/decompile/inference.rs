use super::Names;
use super::references::ReferenceGroups;
use super::source::script_name;
use crate::arguments::{
    command_hints, command_parameters, command_returns, expression_types, proc_hints, stack_hints,
};
use crate::clientscript::hooks::{self, HookArg};
use crate::lexer::Lexer;
use crate::parser::{
    BinOp, Expr, ScriptDeclaration, ScriptFile, Statement, StringPart, array_name,
};
use crate::symbol::{SymbolKind, SymbolRegistry, SymbolTable};
use crate::token::Kind;
use crate::types::{BaseVarType, Type};
use std::collections::{HashMap, HashSet};
use std::mem;
use std::path::PathBuf;

struct Node {
    parent: usize,
    kind: BaseVarType,
    ty: Option<Type>,
    conflict: bool,
    /// Numeric use rules out weak type hints, including colours guessed from literals.
    numeric: bool,
    unused_local: bool,
    non_int: bool,
    zero_or_one: bool,
    not_boolean: bool,
    /// A namedobj only by what takes it: holding one takes being given one.
    only_taken: bool,
}

#[derive(Clone)]
struct Scope {
    locals: HashMap<String, usize>,
    symbols: SymbolTable,
    params: Vec<usize>,
    returns: Vec<usize>,
    arrays: HashMap<i32, usize>,
    /// Arrays the script reads without defining: they come in as parameters.
    array_params: HashMap<i32, usize>,
}

pub struct Inferred {
    pub params: Vec<Type>,
    pub returns: Vec<Type>,
    pub locals: HashMap<String, Type>,
    /// The stacks of the parameters, in the order the first caller pushes them.
    pub order: Option<Vec<BaseVarType>>,
}

/// What a client event value holds.
fn event_type(name: &str) -> Option<Type> {
    Some(match name {
        "event_com" | "event_com2" => Type::Component,
        "event_keycode" => Type::Key,
        "event_keychar" => Type::Char,
        "event_opbase" => Type::String,
        "event_mousex" | "event_mousey" | "event_op" | "event_comsubid" | "event_comsubid2" => {
            Type::Int
        }
        _ => return None,
    })
}

fn wire_parameters(
    registry: &SymbolRegistry,
    name: &str,
    args: &[Expr],
    locals: &SymbolTable,
) -> Vec<Type> {
    if !registry.component_first_command(name) || args.is_empty() {
        return command_parameters(registry, name, args, locals);
    }
    let mut canonical = args.to_vec();
    if let Some(index) = args.iter().rposition(|arg| {
        expression_types(arg, registry, locals)
            .iter()
            .any(|ty| ty.base_type() == BaseVarType::Integer)
    }) {
        let component = canonical.remove(index);
        canonical.insert(0, component);
    }
    let mut parameters = command_parameters(registry, name, &canonical, locals);
    parameters.rotate_left(1);
    parameters
}

fn wire_proc_hints(
    registry: &SymbolRegistry,
    name: &str,
    args: &[Expr],
    locals: &SymbolTable,
) -> Vec<Option<Type>> {
    let parameters = registry
        .lookup_script_by_trigger("proc", name)
        .and_then(|symbol| match &symbol.kind {
            SymbolKind::Script { param_types, .. } => Some(param_types.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    stack_hints(registry, parameters, args, locals)
}

// Selector node -> case key -> matching literal nodes in that case.
type SwitchUses = HashMap<usize, HashMap<i32, Vec<usize>>>;

struct ScriptUses {
    literals: std::ops::Range<usize>,
    switches: SwitchUses,
    named_components: Vec<i32>,
}

struct Inference<'a> {
    registry: &'a SymbolRegistry,
    nodes: Vec<Node>,
    literals: Vec<(usize, i32)>,
    switch_cases: SwitchUses,
    named_components: Vec<i32>,
    scopes: HashMap<String, Scope>,
    vars: HashMap<String, usize>,
    orders: HashMap<String, Vec<BaseVarType>>,
}

impl Inference<'_> {
    fn node(&mut self, ty: Type) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            parent: id,
            kind: ty.base_type(),
            ty: (!matches!(ty, Type::Int | Type::Long)).then_some(ty),
            conflict: false,
            numeric: false,
            unused_local: false,
            non_int: false,
            zero_or_one: false,
            not_boolean: false,
            only_taken: false,
        });
        id
    }

    fn root(&mut self, id: usize) -> usize {
        let parent = self.nodes[id].parent;
        if parent != id {
            self.nodes[id].parent = self.root(parent);
        }
        self.nodes[id].parent
    }

    fn join(&mut self, a: usize, b: usize) {
        let a = self.root(a);
        let b = self.root(b);
        if a == b || self.nodes[a].kind != self.nodes[b].kind {
            return;
        }
        let (a, b) = (a.min(b), a.max(b));
        let left = self.nodes[a].ty;
        let right = self.nodes[b].ty;
        let only_taken = match (left, right) {
            (Some(_), Some(_)) => self.nodes[a].only_taken && self.nodes[b].only_taken,
            (Some(_), None) => self.nodes[a].only_taken,
            _ => self.nodes[b].only_taken,
        };
        self.nodes[a].only_taken = only_taken;
        self.nodes[b].parent = a;
        let named = |ty: Type| matches!(ty, Type::Obj | Type::NamedObj);
        self.nodes[a].conflict |= self.nodes[b].conflict
            || left
                .zip(right)
                .is_some_and(|(a, b)| a != b && !(named(a) && named(b)));
        self.nodes[a].numeric |= self.nodes[b].numeric;
        self.nodes[a].non_int |= self.nodes[b].non_int;
        self.nodes[a].zero_or_one |= self.nodes[b].zero_or_one;
        self.nodes[a].not_boolean |= self.nodes[b].not_boolean;
        self.nodes[a].ty = match (left, right) {
            (Some(Type::NamedObj), Some(Type::Obj)) => Some(Type::Obj),
            _ => left.or(right),
        };
    }

    fn numeric(&mut self, id: usize) {
        let id = self.root(id);
        self.nodes[id].numeric = true;
        self.nodes[id].not_boolean = true;
    }

    fn parameter(&mut self, ty: Type) -> usize {
        let id = self.node(ty);
        self.nodes[id].only_taken = ty == Type::NamedObj;
        // An int parameter can take a boolean, even when arithmetic would rule it out.
        self.nodes[id].numeric = ty == Type::Int;
        id
    }

    fn bind(&mut self, values: &[usize], targets: &[usize]) {
        for kind in [BaseVarType::Integer, BaseVarType::String, BaseVarType::Long] {
            let values: Vec<_> = values
                .iter()
                .copied()
                .filter(|&id| self.nodes[id].kind == kind)
                .collect();
            let targets: Vec<_> = targets
                .iter()
                .copied()
                .filter(|&id| self.nodes[id].kind == kind)
                .collect();
            for (a, b) in values.into_iter().zip(targets) {
                self.join(a, b);
            }
        }
    }

    fn ty(&mut self, id: usize) -> Type {
        let id = self.root(id);
        let node = &self.nodes[id];
        // A 0/1 literal or comparison only suggests boolean once int and named types are excluded.
        if node.non_int && node.ty.is_none() && node.zero_or_one && !node.not_boolean {
            return Type::Boolean;
        }
        if !node.conflict
            && let Some(ty) = node.ty
            // Chat filters stay numeric in storage, but constrain other inferred types.
            && ty != Type::ChatFilter
            // Packed colours also appear in arithmetic that extracts individual channels.
            && !(node.numeric && ty.is_int_kind() && !ty.is_colour())
        {
            return if ty == Type::NamedObj && node.only_taken {
                Type::Obj
            } else {
                ty
            };
        }
        match node.kind {
            BaseVarType::Integer => Type::Int,
            BaseVarType::String => Type::String,
            BaseVarType::Long => Type::Long,
        }
    }

    // A -1 default rules out int, but many IDs share that default. Only infer
    // a packed coordinate when every non-null value shares a plane and map
    // square with an independently typed coordinate in the same script.
    fn infer_coords(&mut self, scripts: &[ScriptUses]) {
        // Each axis has 14 bits, with the low six locating a tile in its square.
        let square = |value: i32| value & !((0x3f << 14) | 0x3f);
        let mut candidates = HashMap::new();
        let mut squares = HashSet::new();
        let mut conflicts = HashSet::new();
        for script in scripts {
            let range = &script.literals;
            squares.clear();
            for i in range.clone() {
                let (id, value) = self.literals[i];
                if (0..=0x3fff_ffff).contains(&value) && self.ty(id) == Type::Coord {
                    squares.insert(square(value));
                }
            }
            for i in range.clone() {
                let (id, value) = self.literals[i];
                if value == -1 {
                    continue;
                }
                let root = self.root(id);
                let node = &self.nodes[root];
                if node.non_int && !node.numeric && !node.conflict && node.ty.is_none() {
                    let matches = value > 1 && squares.contains(&square(value));
                    candidates
                        .entry(root)
                        .or_insert_with(Vec::new)
                        .push((value, matches));
                } else if node.numeric
                    || node.conflict
                    || node.ty.is_some_and(|ty| ty != Type::Coord)
                {
                    conflicts.insert(value);
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        conflicts.extend(self.registry.components.values().copied());
        for entity in self.registry.entity_ids.values() {
            conflicts.extend(entity.variants.iter().map(|&(_, id)| id));
        }
        for (root, values) in candidates {
            if values
                .iter()
                .all(|(value, matches)| *matches && !conflicts.contains(value))
            {
                self.nodes[root].ty = Some(Type::Coord);
            }
        }
    }

    // The -1 default leaves several possible ID types. Use only independent
    // typed uses common to every non-null return, or a matching cache group.
    fn infer_references(&mut self, evidence: &ReferenceGroups) -> HashMap<i32, HashSet<Type>> {
        let mut known: HashMap<i32, HashSet<Type>> = HashMap::new();
        let mut returned = HashSet::new();
        let mut unresolved: HashMap<usize, Vec<i32>> = HashMap::new();
        for i in 0..self.literals.len() {
            let (id, value) = self.literals[i];
            if value == -1 {
                continue;
            }
            let root = self.root(id);
            let node = &self.nodes[root];
            if node.conflict || node.numeric {
                continue;
            }
            if node.ty.is_none() && node.non_int && !node.zero_or_one {
                unresolved.entry(root).or_default().push(value);
            } else if let Some(ty) = node.ty
                && ty.default_return_value() == -1
                && !crate::typechecker::is_value_type(ty)
            {
                let ty = if ty == Type::NamedObj { Type::Obj } else { ty };
                known.entry(value).or_default().insert(ty);
                if node.non_int {
                    returned.insert(ty);
                }
            }
        }
        for (root, mut values) in unresolved {
            values.sort_unstable();
            values.dedup();
            if values[0] < 0 {
                continue;
            }
            let mut types = known.get(&values[0]).cloned().unwrap_or_default();
            types.retain(|ty| {
                values
                    .iter()
                    .all(|id| known.get(id).is_some_and(|set| set.contains(ty)))
            });
            // IDs can occur in several command argument domains. For a tie,
            // require independent examples of literal returns of that type.
            if types.len() > 1 {
                types.retain(|ty| returned.contains(ty));
            }
            evidence.match_ids(&values, &mut types);
            if types.len() == 1 {
                self.nodes[root].ty = types.into_iter().next();
            }
        }
        known
    }

    // An unused initializer has no data flow to constrain it. Require a related
    // reference in this script and independent evidence for the ID itself.
    fn infer_unused_locals(
        &mut self,
        scripts: &[ScriptUses],
        evidence: &ReferenceGroups,
        known: &HashMap<i32, HashSet<Type>>,
    ) {
        let components: HashSet<_> = self.registry.components.values().copied().collect();
        let mut typed = Vec::new();
        let mut unused = Vec::new();
        for script in scripts {
            typed.clear();
            unused.clear();
            for i in script.literals.clone() {
                let (id, value) = self.literals[i];
                let root = self.root(id);
                let node = &self.nodes[root];
                if node.conflict || node.numeric || value < 0 {
                    continue;
                }
                match node.ty {
                    None if node.unused_local => unused.push((root, value)),
                    Some(ty @ (Type::Graphic | Type::Component | Type::Enum)) => {
                        typed.push((ty, value))
                    }
                    _ => {}
                }
            }
            if unused.is_empty() {
                continue;
            }
            typed.extend(
                script
                    .named_components
                    .iter()
                    .map(|&id| (Type::Component, id)),
            );
            for &(root, value) in &unused {
                let seen = |ty| known.get(&value).is_some_and(|types| types.contains(&ty));
                let component = value >> 16 != 0
                    && components.contains(&value)
                    && typed
                        .iter()
                        .any(|&(ty, id)| ty == Type::Component && id >> 16 == value >> 16);
                let graphic = seen(Type::Graphic)
                    && typed.iter().any(|&(ty, id)| {
                        ty == Type::Graphic && (id == value || evidence.related_sprites(id, value))
                    });
                let middle_enum = seen(Type::Enum)
                    && value < i32::MAX
                    && typed.contains(&(Type::Enum, value - 1))
                    && typed.contains(&(Type::Enum, value + 1));
                self.nodes[root].ty = match (component, graphic, middle_enum) {
                    (true, false, false) => Some(Type::Component),
                    (false, true, false) => Some(Type::Graphic),
                    (false, false, true) => Some(Type::Enum),
                    _ => None,
                };
            }
        }
    }

    fn infer_switches(&mut self, scripts: &[ScriptUses]) {
        let mut keys: HashMap<usize, HashSet<i32>> = HashMap::new();
        let mut candidates: HashMap<usize, HashSet<Type>> = HashMap::new();
        for script in scripts {
            if script.switches.is_empty() {
                continue;
            }
            // Compare the complete set of keys with the values fed to each
            // typed slot in this script, e.g. a proc parameter or return.
            let mut slots: HashMap<usize, HashSet<i32>> = HashMap::new();
            for i in script.literals.clone() {
                let (id, value) = self.literals[i];
                let ty = self.ty(id);
                if value >= 0
                    && ty.allow_switch()
                    && !ty.is_int_kind()
                    && !crate::typechecker::is_value_type(ty)
                {
                    slots.entry(self.root(id)).or_default().insert(value);
                }
            }
            for (&selector, cases) in &script.switches {
                let selector = self.root(selector);
                let node = &self.nodes[selector];
                if node.ty.is_some() || node.conflict || node.numeric {
                    continue;
                }
                keys.entry(selector).or_default().extend(cases.keys());
                if cases.len() < 2 || cases.keys().all(|&key| matches!(key, 0 | 1)) {
                    continue;
                }
                for (&slot, values) in &slots {
                    if !cases.keys().all(|key| values.contains(key)) {
                        continue;
                    }
                    // A remapping can also return other IDs. In that case
                    // require an actual use of each key in its own branch.
                    if values.len() == cases.len()
                        || cases
                            .values()
                            .all(|uses| uses.iter().any(|&id| self.root(id) == slot))
                    {
                        candidates
                            .entry(selector)
                            .or_default()
                            .insert(self.ty(slot));
                    }
                }
            }
        }
        // An unrelated value from a caller or assignment invalidates the hint.
        for i in 0..self.literals.len() {
            let (id, value) = self.literals[i];
            let root = self.root(id);
            if value != -1 && keys.get(&root).is_some_and(|keys| !keys.contains(&value)) {
                candidates.remove(&root);
            }
        }
        for (selector, types) in candidates {
            if types.len() == 1 {
                self.nodes[selector].ty = types.into_iter().next();
            }
        }
    }

    // Only reuse RGB when every typed use agrees. Packed colours and palette
    // indices need direct evidence since their values overlap ordinary numbers.
    fn infer_colours(&mut self) {
        let mut known = HashMap::new();
        let mut unresolved = Vec::new();
        for i in 0..self.literals.len() {
            let (id, value) = self.literals[i];
            let root = self.root(id);
            let node = &self.nodes[root];
            if node.ty.is_none() && !node.numeric && !node.non_int && !node.conflict {
                unresolved.push((root, value));
            } else {
                *known.entry(value).or_insert(true) &=
                    !node.numeric && self.ty(root) == Type::Colour;
            }
        }
        let mut candidates = HashMap::new();
        for (root, value) in unresolved {
            *candidates.entry(root).or_insert(true) &= known.get(&value) == Some(&true);
        }
        for (root, colour) in candidates {
            if colour {
                self.nodes[root].ty = Some(Type::Colour);
            }
        }
    }

    fn declarations(&mut self, body: &[Statement], scope: &mut Scope) {
        for statement in body {
            match statement {
                Statement::VarDeclaration {
                    name,
                    var_type,
                    value,
                    ..
                } => {
                    let id = self.node(*var_type);
                    self.nodes[id].unused_local =
                        *var_type == Type::Int && matches!(value, Some(Expr::IntLiteral(2..)));
                    scope.locals.insert(name.clone(), id);
                    scope.symbols.define(
                        name.clone(),
                        SymbolKind::LocalVar {
                            var_type: *var_type,
                            slot: 0,
                            is_array: false,
                        },
                    );
                }
                Statement::ArrayDeclaration {
                    name,
                    element_type,
                    size,
                    ..
                } => {
                    let id = self.node(*element_type);
                    scope.locals.insert(name.clone(), id);
                    scope.symbols.define(
                        name.clone(),
                        SymbolKind::LocalVar {
                            var_type: *element_type,
                            slot: 0,
                            is_array: true,
                        },
                    );
                    if let Some((_, array)) = array_name(name) {
                        scope.arrays.insert(array, id);
                        if matches!(size, Expr::NullLiteral) {
                            scope.array_params.insert(array, id);
                        }
                    }
                }
                Statement::If {
                    body,
                    else_if,
                    else_body,
                    ..
                } => {
                    self.declarations(body, scope);
                    for (_, body, _) in else_if {
                        self.declarations(body, scope);
                    }
                    if let Some(body) = else_body {
                        self.declarations(body, scope);
                    }
                }
                Statement::While { body, .. } => self.declarations(body, scope),
                Statement::Switch { cases, default, .. } => {
                    for case in cases {
                        self.declarations(&case.body, scope);
                    }
                    if let Some(body) = default {
                        self.declarations(body, scope);
                    }
                }
                _ => {}
            }
        }
    }

    /// `&` and `|` in a calc work on numbers.
    fn calc(&mut self, expr: &Expr, scope: &Scope) -> Vec<usize> {
        if let Expr::LogicalOp { lhs, rhs, .. } = expr {
            for side in [lhs, rhs] {
                for id in self.calc(side, scope) {
                    self.numeric(id);
                }
            }
            return vec![self.node(Type::Int)];
        }
        self.expr(expr, scope, None)
    }

    fn expr(&mut self, expr: &Expr, scope: &Scope, hint: Option<Type>) -> Vec<usize> {
        let values = match expr {
            Expr::LocalVar(name, _) => {
                let local = scope.locals.get(name).copied();
                if let Some(id) = local {
                    self.nodes[id].unused_local = false;
                }
                local.into_iter().collect()
            }
            Expr::IntLiteral(value) => {
                let id = self.node(hint.unwrap_or(Type::Int));
                self.literals.push((id, *value));
                self.nodes[id].zero_or_one = matches!(value, 0 | 1);
                self.nodes[id].not_boolean = !self.nodes[id].zero_or_one;
                vec![id]
            }
            Expr::StringLiteral(_) => vec![self.node(hint.unwrap_or(Type::String))],
            Expr::LongLiteral(_) => vec![self.node(Type::Long)],
            Expr::BoolLiteral(_) => vec![self.node(Type::Boolean)],
            Expr::CoordLiteral(value) => {
                let id = self.node(Type::Coord);
                self.literals.push((id, *value));
                vec![id]
            }
            Expr::GameVar(name, _) => {
                if let Some(&id) = self.vars.get(name) {
                    vec![id]
                } else {
                    // A variable reads as the type it declares.
                    let ty = self
                        .registry
                        .lookup_game_var(name)
                        .and_then(|symbol| {
                            if let SymbolKind::GameVar { var_type, .. } = symbol.kind {
                                Some(var_type)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(Type::Int);
                    let id = self.node(ty);
                    self.vars.insert(name.clone(), id);
                    vec![id]
                }
            }
            Expr::Calc(value) => self.calc(value, scope),
            Expr::BinaryOp { op, lhs, rhs } => {
                let left = self.expr(lhs, scope, None);
                let right = self.expr(rhs, scope, None);
                if matches!(
                    op,
                    BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq
                ) {
                    if let ([a], [b]) = (left.as_slice(), right.as_slice()) {
                        self.join(*a, *b);
                    }
                } else {
                    for id in left.into_iter().chain(right) {
                        self.numeric(id);
                    }
                }
                vec![self.node(Type::Int)]
            }
            Expr::LogicalOp { lhs, rhs, .. } => {
                self.expr(lhs, scope, None);
                self.expr(rhs, scope, None);
                vec![self.node(Type::Int)]
            }
            Expr::JoinedString { parts } => {
                for part in parts {
                    if let StringPart::Expr(value) = part {
                        self.expr(value, scope, None);
                    }
                }
                vec![self.node(Type::String)]
            }
            Expr::CommandCall { name, args, .. } => {
                let name = name.trim_start_matches('.');
                let lowered = hooks::lower(self.registry, name, args, &scope.symbols, 1)
                    .ok()
                    .flatten();
                let args = lowered.as_deref().unwrap_or(args);
                let hook = self.registry.hook_commands.get(name).copied();
                if let Some(explicit) = hook
                    && let Some(Expr::Identifier(target)) = args.first()
                    && let Some(signature) = args
                        .len()
                        .checked_sub(1 + usize::from(explicit))
                        .and_then(|index| args.get(index))
                    && let Expr::StringLiteral(signature) = signature
                {
                    let key = format!("clientscript:{target}");
                    if let Some(callee) = self.scopes.get(&key).cloned() {
                        let types: Vec<_> = signature
                            .trim_end_matches('Y')
                            .chars()
                            .map(|ch| Type::from_char(ch).unwrap_or(Type::Int))
                            .collect();
                        self.orders
                            .entry(key)
                            .or_insert_with(|| types.iter().map(Type::base_type).collect());
                        let values: Vec<_> = args
                            .iter()
                            .skip(1)
                            .take(types.len())
                            .zip(&types)
                            .flat_map(|(arg, &ty)| {
                                // A quoted name is a reference of the type the hook takes.
                                let hint = matches!(arg, Expr::StringLiteral(_)).then_some(ty);
                                self.expr(arg, scope, hint)
                            })
                            .collect();
                        self.bind(&values, &callee.params);
                        for base in [BaseVarType::Integer, BaseVarType::String, BaseVarType::Long] {
                            let params: Vec<_> = callee
                                .params
                                .iter()
                                .copied()
                                .filter(|&param| self.nodes[param].kind == base)
                                .collect();
                            for (param, ty) in params
                                .into_iter()
                                .zip(types.iter().filter(|ty| ty.base_type() == base))
                            {
                                if !matches!(ty, Type::Int) {
                                    let target = self.node(*ty);
                                    self.join(param, target);
                                }
                            }
                        }
                    }
                }
                let parameters = wire_parameters(self.registry, name, args, &scope.symbols);
                let hints = stack_hints(self.registry, &parameters, args, &scope.symbols);
                if parameters.len() > args.len() && hook.is_none() {
                    // One proc can supply several command parameters, one type per stack slot.
                    let values: Vec<_> = args
                        .iter()
                        .zip(hints)
                        .flat_map(|(arg, hint)| {
                            self.expr(
                                arg,
                                scope,
                                hint.filter(|_| {
                                    matches!(arg, Expr::StringLiteral(_) | Expr::NullLiteral)
                                }),
                            )
                        })
                        .collect();
                    let targets: Vec<_> = parameters
                        .into_iter()
                        .map(|ty| self.parameter(ty))
                        .collect();
                    self.bind(&values, &targets);
                } else {
                    for (arg, hint) in args.iter().zip(hints) {
                        // A hook's own signature calls everything without a type an int.
                        self.expr(
                            arg,
                            scope,
                            hint.filter(|ty| hook.is_none() || *ty != Type::Int),
                        );
                    }
                }
                command_returns(self.registry, name, args)
                    .into_iter()
                    .map(|ty| self.node(ty))
                    .collect()
            }
            Expr::Identifier(name)
                if self
                    .registry
                    .lookup_command(name.trim_start_matches('.'))
                    .is_some() =>
            {
                command_returns(self.registry, name, &[])
                    .into_iter()
                    .map(|ty| self.node(ty))
                    .collect()
            }
            Expr::ProcCall { name, args, .. } => {
                let key = format!("proc:{name}");
                let callee = self.scopes.get(&key).cloned();
                let hints = wire_proc_hints(self.registry, name, args, &scope.symbols);
                let values: Vec<_> = args
                    .iter()
                    .enumerate()
                    .flat_map(|(i, arg)| {
                        let hint = hints
                            .get(i)
                            .copied()
                            .flatten()
                            .filter(|ty| *ty != Type::Int);
                        self.expr(arg, scope, hint)
                    })
                    .collect();
                if let Some(callee) = callee {
                    let kinds = values.iter().map(|&id| self.nodes[id].kind).collect();
                    self.orders.entry(key).or_insert(kinds);
                    // An array goes by its number: both sides name the same one.
                    let mut slot = 0;
                    for arg in args {
                        if let Expr::IntLiteral(array) = arg
                            && let Some(&target) = callee.array_params.get(&slot)
                            && let Some(&source) = scope.arrays.get(array)
                        {
                            self.join(source, target);
                        }
                        if !matches!(
                            arg,
                            Expr::StringLiteral(_)
                                | Expr::JoinedString { .. }
                                | Expr::LongLiteral(_)
                        ) {
                            slot += 1;
                        }
                    }
                    self.bind(&values, &callee.params);
                    callee.returns
                } else {
                    Vec::new()
                }
            }
            Expr::MultiAssign(targets, _) | Expr::Tuple(targets) => targets
                .iter()
                .flat_map(|expr| self.expr(expr, scope, None))
                .collect(),
            Expr::ArrayAccess { name, index } => {
                self.expr(index, scope, None);
                match scope.locals.get(name) {
                    Some(&id) => vec![id],
                    None => vec![self.node(Type::Int)],
                }
            }
            Expr::Identifier(name) if event_type(name).is_some() => {
                vec![self.node(event_type(name).unwrap())]
            }
            _ => vec![self.node(hint.unwrap_or(Type::Int))],
        };
        if let (Some(ty), [value]) = (hint, values.as_slice()) {
            if let Expr::Identifier(name) | Expr::StringLiteral(name) = expr {
                if let Some(id) = self.registry.lookup_entity_id_typed(name, ty) {
                    self.literals.push((*value, id));
                } else if ty == Type::Component
                    && let Some(id) = self.registry.lookup_reference(name, ty)
                {
                    // Keep component names local so they cannot affect return types in other scripts.
                    self.named_components.push(id);
                }
            }
            let target = self.parameter(ty);
            self.join(*value, target);
        }
        values
    }

    fn body(&mut self, body: &[Statement], scope: &Scope) {
        for statement in body {
            match statement {
                Statement::VarDeclaration {
                    name,
                    value: Some(value),
                    ..
                } => {
                    let values = self.expr(value, scope, None);
                    if let Some(&target) = scope.locals.get(name) {
                        self.bind(&values, &[target]);
                    }
                }
                Statement::Assignment { target, value, .. } => {
                    let values = self.expr(value, scope, None);
                    let targets = self.expr(target, scope, None);
                    self.bind(&values, &targets);
                }
                Statement::Expression { expr, .. }
                | Statement::ArrayDeclaration { size: expr, .. } => {
                    self.expr(expr, scope, None);
                }
                Statement::Return { values, .. } => {
                    let values: Vec<_> = values
                        .iter()
                        .flat_map(|value| self.expr(value, scope, None))
                        .collect();
                    self.bind(&values, &scope.returns);
                }
                Statement::If {
                    condition,
                    body,
                    else_if,
                    else_body,
                    ..
                } => {
                    self.expr(condition, scope, None);
                    self.body(body, scope);
                    for (condition, body, _) in else_if {
                        self.expr(condition, scope, None);
                        self.body(body, scope);
                    }
                    if let Some(body) = else_body {
                        self.body(body, scope);
                    }
                }
                Statement::While {
                    condition, body, ..
                } => {
                    self.expr(condition, scope, None);
                    self.body(body, scope);
                }
                Statement::Switch {
                    expr,
                    cases,
                    default,
                    ..
                } => {
                    let selector = self.expr(expr, scope, None);
                    for case in cases {
                        let start = self.literals.len();
                        self.body(&case.body, scope);
                        if let ([selector], Expr::LocalVar(..) | Expr::GameVar(..)) =
                            (selector.as_slice(), expr)
                        {
                            let uses = self.switch_cases.entry(*selector).or_default();
                            for key in &case.values {
                                if let Expr::IntLiteral(key) = key
                                    && *key != -1
                                {
                                    uses.entry(*key).or_default().extend(
                                        self.literals[start..].iter().filter_map(|&(id, value)| {
                                            (value == *key).then_some(id)
                                        }),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(body) = default {
                        self.body(body, scope);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The event a hook's value stands for.
pub fn event_name(value: i32, registry: &SymbolRegistry) -> Option<&str> {
    (i32::MIN + 1..=i32::MIN + 9)
        .contains(&value)
        .then(|| registry.integer_constant_name(value, "event_"))
        .flatten()
}

/// A hook's int as a literal of the type its script takes.
pub fn hook_literal(
    value: i32,
    ty: Option<Type>,
    names: &dyn Names,
    registry: &SymbolRegistry,
) -> Expr {
    if let Some(name) = event_name(value, registry) {
        return Expr::Identifier(name.to_owned());
    }
    let mut literal = Expr::IntLiteral(value);
    format_expr(&mut literal, ty, names, registry, &SymbolTable::new(), true);
    literal
}

/// The scripts' types, and what each variable they use turned out to be.
pub fn infer(
    files: &[(u32, ScriptFile)],
    component_hooks: &[Vec<HookArg>],
    registry: &SymbolRegistry,
    references: &ReferenceGroups,
) -> (HashMap<u32, Inferred>, Vec<(String, Type)>) {
    let mut inference = Inference {
        registry,
        nodes: Vec::new(),
        literals: Vec::new(),
        switch_cases: HashMap::new(),
        named_components: Vec::new(),
        scopes: HashMap::new(),
        vars: HashMap::new(),
        orders: HashMap::new(),
    };
    for (_, file) in files {
        let script = &file.scripts[0];
        let mut scope = Scope {
            locals: HashMap::new(),
            symbols: SymbolTable::new(),
            params: Vec::new(),
            returns: Vec::new(),
            arrays: HashMap::new(),
            array_params: HashMap::new(),
        };
        for param in &script.params {
            let id = inference.node(param.param_type);
            scope.params.push(id);
            scope.locals.insert(param.name.clone(), id);
            scope.symbols.define(
                param.name.clone(),
                SymbolKind::ScriptParam {
                    param_type: param.param_type,
                    slot: 0,
                },
            );
        }
        let defaults = match script.body.last() {
            Some(Statement::Return { values, .. }) => values.as_slice(),
            _ => &[],
        };
        scope.returns = script
            .return_types
            .iter()
            .enumerate()
            .map(|(slot, &ty)| {
                let id = inference.node(ty);
                inference.nodes[id].non_int =
                    matches!(defaults.get(slot), Some(Expr::IntLiteral(-1)));
                inference.nodes[id].not_boolean =
                    matches!(defaults.get(slot), Some(Expr::IntLiteral(0)));
                id
            })
            .collect();
        inference.declarations(&script.body, &mut scope);
        inference
            .scopes
            .insert(format!("{}:{}", script.trigger, script.name), scope);
    }
    let mut scripts = Vec::with_capacity(files.len());
    for (_, file) in files {
        let script = &file.scripts[0];
        let key = format!("{}:{}", script.trigger, script.name);
        let scope = inference.scopes[&key].clone();
        let body = match script.body.as_slice() {
            [body @ .., Statement::Return { .. }] => body,
            body => body,
        };
        let start = inference.literals.len();
        inference.body(body, &scope);
        scripts.push(ScriptUses {
            literals: start..inference.literals.len(),
            switches: mem::take(&mut inference.switch_cases),
            named_components: mem::take(&mut inference.named_components),
        });
    }
    let keys: HashMap<i32, String> = files
        .iter()
        .map(|(id, file)| {
            let script = &file.scripts[0];
            (*id as i32, format!("{}:{}", script.trigger, script.name))
        })
        .collect();
    for hook in component_hooks {
        if let Some(HookArg::Int(script)) = hook.first()
            && let Some(key) = keys.get(script)
        {
            let callee = inference.scopes[key].clone();
            let values: Vec<_> = hook[1..]
                .iter()
                .map(|value| {
                    let ty = match value {
                        HookArg::String(_) => Type::String,
                        HookArg::Int(value) => event_name(*value, registry)
                            .and_then(event_type)
                            .unwrap_or(Type::Int),
                    };
                    inference.node(ty)
                })
                .collect();
            let kinds = values.iter().map(|&id| inference.nodes[id].kind).collect();
            inference.orders.entry(key.clone()).or_insert(kinds);
            inference.bind(&values, &callee.params);
        }
    }
    inference.infer_coords(&scripts);
    let known = inference.infer_references(references);
    inference.infer_switches(&scripts);
    inference.infer_colours();
    inference.infer_unused_locals(&scripts, references, &known);

    let vars: Vec<_> = inference
        .vars
        .iter()
        .map(|(name, &id)| (name.clone(), id))
        .collect();
    let vars = vars
        .into_iter()
        .map(|(name, id)| (name, inference.ty(id)))
        .collect();
    let scripts = files
        .iter()
        .map(|(id, file)| {
            let script = &file.scripts[0];
            let key = format!("{}:{}", script.trigger, script.name);
            let scope = inference.scopes[&key].clone();
            let order = inference.orders.get(&key).cloned();
            let array_params = scope.array_params.clone();
            let mut locals = scope.locals;
            for (array, id) in scope.arrays {
                locals.insert(format!("array{array}"), id);
            }
            (
                *id,
                Inferred {
                    params: scope
                        .params
                        .into_iter()
                        .enumerate()
                        .map(|(slot, id)| {
                            if array_params.contains_key(&(slot as i32)) {
                                Type::IntArray
                            } else {
                                inference.ty(id)
                            }
                        })
                        .collect(),
                    returns: scope
                        .returns
                        .into_iter()
                        .enumerate()
                        .map(|(slot, id)| {
                            let ty = inference.ty(id);
                            if let Some(Statement::Return { values, .. }) = script.body.last()
                                && let Some(Expr::IntLiteral(value)) = values.get(slot)
                                && ty.default_return_value() != *value
                            {
                                return script.return_types[slot];
                            }
                            ty
                        })
                        .collect(),
                    locals: locals
                        .into_iter()
                        .map(|(name, id)| (name, inference.ty(id)))
                        .collect(),
                    order,
                },
            )
        })
        .collect();
    (scripts, vars)
}

pub fn named_literal(
    value: i32,
    ty: Type,
    names: &dyn Names,
    registry: &SymbolRegistry,
) -> Option<Expr> {
    if ty == Type::Boolean && matches!(value, 0 | 1) {
        return Some(Expr::BoolLiteral(value == 1));
    }
    if ty.is_int_kind()
        || matches!(
            ty,
            Type::Int
                | Type::String
                | Type::Long
                | Type::Boolean
                | Type::Char
                | Type::Coord
                | Type::IntArray
        )
    {
        return None;
    }
    if value == -1 {
        return Some(Expr::NullLiteral);
    }
    let id = u32::try_from(value).ok()?;
    let name = match ty {
        Type::Component => format!(
            "{}:{}",
            names.name("interface", id >> 16),
            names.component_name(id >> 16, id & 0xffff)
        ),
        Type::ClientScript => script_name(names, id),
        Type::Graphic => names.name("sprites", id),
        Type::NamedObj => names.name("obj", id),
        Type::IdKit => names.name("idk", id),
        Type::MapArea => names.name("wma", id),
        _ => names.name(ty.name(), id),
    };
    if registry.lookup_reference(&name, ty) != Some(value) {
        let placeholder = format!("{}_{id}", ty.name());
        return (registry.lookup_reference(&placeholder, ty) == Some(value))
            .then_some(Expr::Identifier(placeholder));
    }
    Some(if name.split(':').all(bare_name) {
        Expr::Identifier(name)
    } else {
        Expr::StringLiteral(name)
    })
}

fn bare_name(part: &str) -> bool {
    if part.starts_with(|ch: char| ch.is_ascii_digit()) {
        return Lexer::new(part, &PathBuf::new()).tokenize().is_ok_and(|tokens| {
            matches!(tokens.as_slice(), [token, _] if token.kind == Kind::Identifier && token.value == part)
        });
    }
    !part.is_empty()
        && part
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !matches!(
            part,
            "true" | "false" | "null" | "if" | "else" | "while" | "return"
        )
}

fn format_expr(
    expr: &mut Expr,
    hint: Option<Type>,
    names: &dyn Names,
    registry: &SymbolRegistry,
    locals: &SymbolTable,
    canonical: bool,
) {
    if canonical
        && let Expr::StringLiteral(value) = expr
        && value.is_empty()
        && let Some(SymbolKind::Constant {
            const_type: Type::String,
            string_value: Some(text),
            ..
        }) = registry.lookup_constant("string_empty").map(|s| &s.kind)
        && text.is_empty()
    {
        *expr = Expr::ConstantVar("string_empty".into(), 0);
        return;
    }
    if let Expr::BoolLiteral(value) = expr
        && hint != Some(Type::Boolean)
    {
        *expr = Expr::IntLiteral(i32::from(*value));
    }
    if matches!(expr, Expr::LongLiteral(-1)) && hint == Some(Type::ClanForumQfc) {
        *expr = Expr::NullLiteral;
        return;
    }
    if let Expr::IntLiteral(value) = expr {
        match hint {
            Some(Type::Argb | Type::Hsl32) => {
                *expr = Expr::Identifier(format!("0x{value:08x}"));
                return;
            }
            Some(Type::Rgb15 | Type::Hsl | Type::Gray12) => {
                if *value >= 0 {
                    let width = if hint == Some(Type::Gray12) { 3 } else { 4 };
                    *expr = Expr::Identifier(format!("0x{value:0width$x}"));
                }
                return;
            }
            Some(Type::ColourIndex) => return,
            _ => {}
        }
        if *value == -1
            && hint.is_some_and(|ty| {
                matches!(ty, Type::Coord | Type::Char | Type::Boolean) || ty.is_int_kind()
            })
        {
            *expr = Expr::NullLiteral;
            return;
        }
        if hint == Some(Type::IntArray) {
            let name = format!("array{value}");
            let element = match locals.lookup(&name).map(|symbol| &symbol.kind) {
                Some(SymbolKind::LocalVar { var_type, .. }) => *var_type,
                _ => Type::Int,
            };
            *expr = Expr::Identifier(format!("{}{name}", element.name()));
            return;
        }
        if hint == Some(Type::Coord) && (0..=0x3fffffff).contains(value) {
            *expr = Expr::CoordLiteral(*value);
            return;
        }
        let constant = match (*value, hint) {
            (i32::MAX, _) => Some("max_32bit_int"),
            (i32::MIN, _) => Some("min_32bit_int"),
            _ => None,
        };
        let prefixed = match hint {
            Some(Type::Key) => Some("key_"),
            Some(Type::ChatType) => Some("chattype_"),
            Some(Type::ChatFilter) => Some("chatfilter_"),
            Some(Type::WindowMode) => Some("windowmode_"),
            Some(Type::PlatformType) => Some("platformtype_"),
            _ => None,
        }
        .and_then(|prefix| registry.integer_constant_name(*value, prefix));
        if let Some(name) = constant.or(prefixed)
            && registry.lookup_constant(name).is_some()
        {
            *expr = Expr::ConstantVar(name.to_owned(), 0);
            return;
        }
        if let Some(named) = hint.and_then(|ty| named_literal(*value, ty, names, registry)) {
            *expr = named;
            return;
        }
        let names: &[&str] = match hint {
            Some(Type::IntBool) if canonical => &["false", "true"],
            Some(Type::IfType) => &[
                "iftype_layer",
                "iftype_inputbox",
                "iftype_inv",
                "iftype_rectangle",
                "iftype_text",
                "iftype_graphic",
                "iftype_model",
                "iftype_invtext",
                "iftype_tooltip",
                "iftype_line",
            ],
            Some(Type::SetPosH) => &[
                "setpos_abs_left",
                "setpos_abs_centre",
                "setpos_abs_right",
                "setpos_rel_left",
                "setpos_rel_centre",
                "setpos_rel_right",
            ],
            Some(Type::SetPosV) => &[
                "setpos_abs_top",
                "setpos_abs_centre",
                "setpos_abs_bottom",
                "setpos_rel_top",
                "setpos_rel_centre",
                "setpos_rel_bottom",
            ],
            Some(Type::SetSize) => &[
                "setsize_abs",
                "setsize_minus",
                "setsize_rel",
                "",
                "setsize_aspect",
            ],
            Some(Type::SetTextAlignH) => &[
                "settextalign_left",
                "settextalign_centre",
                "settextalign_right",
            ],
            Some(Type::SetTextAlignV) => &[
                "settextalign_top",
                "settextalign_centre",
                "settextalign_bottom",
            ],
            _ => &[],
        };
        let name = if hint == Some(Type::Colour) {
            match *value {
                0 => Some("black"),
                0xff => Some("blue"),
                0xff00 => Some("green"),
                0xffff => Some("cyan"),
                0xff0000 => Some("red"),
                0xff00ff => Some("magenta"),
                0xffff00 => Some("yellow"),
                0xffffff => Some("white"),
                _ => None,
            }
        } else {
            usize::try_from(*value)
                .ok()
                .and_then(|index| names.get(index).copied())
        };
        if let Some(name) = name && registry.lookup_constant(name).is_some_and(|symbol| matches!(symbol.kind, SymbolKind::Constant { int_value: Some(v), .. } if v == *value)) {
            *expr = Expr::ConstantVar(name.to_owned(), 0);
            return;
        }
        if hint == Some(Type::Colour) {
            *expr = Expr::Identifier(if (*value as u32) > 0xffffff {
                format!("0x{:08x}", *value as u32)
            } else {
                format!("0x{:06x}", *value as u32)
            });
            return;
        }
    }
    match expr {
        Expr::CommandCall { name, args, .. } => {
            let command = name.trim_start_matches('.');
            let hints = if canonical {
                command_hints(registry, command, args, locals)
            } else {
                stack_hints(
                    registry,
                    &wire_parameters(registry, command, args, locals),
                    args,
                    locals,
                )
            };
            let hook_end = hooks::arguments_end(registry, name, args);
            for (i, arg) in args.iter_mut().enumerate() {
                // Keep the hook signature literal until compact consumes it.
                if Some(i) == hook_end && matches!(arg, Expr::StringLiteral(_)) {
                    continue;
                }
                format_expr(
                    arg,
                    hints.get(i).copied().flatten(),
                    names,
                    registry,
                    locals,
                    canonical,
                );
            }
            // What a hook's script takes says how its arguments print.
            let target_index = usize::from(registry.component_first_command(name));
            if canonical
                && let Some(end) = hook_end
                && let Some(Expr::Identifier(target)) = args.get(target_index).cloned()
            {
                let start = target_index + 1;
                let hints = hooks::argument_hints(registry, &target, &args[start..end], locals);
                for (arg, hint) in args[start..end].iter_mut().zip(hints) {
                    format_expr(arg, hint, names, registry, locals, canonical);
                }
            }
            if canonical {
                hooks::compact(registry, name, args, locals);
            }
            if args.is_empty()
                && !name.starts_with("__")
                && registry
                    .lookup_entity_id(name.trim_start_matches('.'))
                    .is_none()
                && registry
                    .lookup_constant(name.trim_start_matches('.'))
                    .is_none()
            {
                *expr = Expr::Identifier(name.clone());
            }
        }
        Expr::ProcCall { name, args, .. } => {
            let hints = if canonical {
                proc_hints(registry, name, args, locals)
            } else {
                wire_proc_hints(registry, name, args, locals)
            };
            for (i, arg) in args.iter_mut().enumerate() {
                format_expr(
                    arg,
                    hints.get(i).copied().flatten(),
                    names,
                    registry,
                    locals,
                    canonical,
                );
            }
        }
        Expr::Tuple(values) => {
            for value in values {
                format_expr(value, hint, names, registry, locals, canonical);
            }
        }
        Expr::BinaryOp {
            op: op @ (BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq),
            lhs,
            rhs,
        } => {
            // `=` and `!` read a value by the other side's type; the others
            // only an id, which the compiler wants by name too.
            let equality = matches!(op, BinOp::Eq | BinOp::NotEq);
            let reads = |ty: &Type| equality || !crate::typechecker::is_value_type(*ty);
            let left = expression_types(lhs, registry, locals)
                .first()
                .copied()
                .filter(reads);
            let right = expression_types(rhs, registry, locals)
                .first()
                .copied()
                .filter(reads);
            format_expr(lhs, right, names, registry, locals, canonical);
            format_expr(rhs, left, names, registry, locals, canonical);
        }
        Expr::BinaryOp { lhs, rhs, .. } | Expr::LogicalOp { lhs, rhs, .. } => {
            format_expr(lhs, None, names, registry, locals, canonical);
            format_expr(rhs, None, names, registry, locals, canonical);
        }
        Expr::Calc(value) => format_expr(value, None, names, registry, locals, canonical),
        Expr::ArrayAccess { index, .. } => {
            format_expr(index, None, names, registry, locals, canonical)
        }
        Expr::JoinedString { parts } => {
            for part in parts {
                if let StringPart::Expr(value) = part {
                    format_expr(value, None, names, registry, locals, canonical);
                }
            }
        }
        _ => {}
    }
}

fn format_body(
    body: &mut [Statement],
    names: &dyn Names,
    registry: &SymbolRegistry,
    locals: &mut SymbolTable,
    returns: &[Type],
    canonical: bool,
) {
    for statement in body {
        match statement {
            Statement::VarDeclaration {
                name,
                var_type,
                value,
                ..
            } => {
                locals.define(
                    name.clone(),
                    SymbolKind::LocalVar {
                        var_type: *var_type,
                        slot: 0,
                        is_array: false,
                    },
                );
                if let Some(value) = value {
                    format_expr(value, Some(*var_type), names, registry, locals, canonical);
                }
            }
            Statement::Assignment { target, value, .. } => {
                let hints = expression_types(target, registry, locals);
                if let Expr::Tuple(values) = value {
                    for (i, value) in values.iter_mut().enumerate() {
                        format_expr(
                            value,
                            hints.get(i).copied(),
                            names,
                            registry,
                            locals,
                            canonical,
                        );
                    }
                } else {
                    format_expr(
                        value,
                        hints.first().copied(),
                        names,
                        registry,
                        locals,
                        canonical,
                    );
                }
            }
            Statement::ArrayDeclaration {
                name,
                element_type,
                size,
                ..
            } => {
                locals.define(
                    name.clone(),
                    SymbolKind::LocalVar {
                        var_type: *element_type,
                        slot: 0,
                        is_array: true,
                    },
                );
                format_expr(size, None, names, registry, locals, canonical);
            }
            Statement::Expression { expr, .. } => {
                format_expr(expr, None, names, registry, locals, canonical)
            }
            Statement::Return { values, .. } => {
                let hints = stack_hints(registry, returns, values, locals);
                for (value, hint) in values.iter_mut().zip(hints) {
                    format_expr(value, hint, names, registry, locals, canonical);
                }
            }
            Statement::If {
                condition,
                body,
                else_if,
                else_body,
                ..
            } => {
                format_expr(condition, None, names, registry, locals, canonical);
                format_body(body, names, registry, locals, returns, canonical);
                for (condition, body, _) in else_if {
                    format_expr(condition, None, names, registry, locals, canonical);
                    format_body(body, names, registry, locals, returns, canonical);
                }
                if let Some(body) = else_body {
                    format_body(body, names, registry, locals, returns, canonical);
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                format_expr(condition, None, names, registry, locals, canonical);
                format_body(body, names, registry, locals, returns, canonical);
            }
            Statement::Switch {
                switch_type,
                expr,
                cases,
                default,
                ..
            } => {
                let hint = expression_types(expr, registry, locals).first().copied();
                if let Some(ty) = hint
                    && ty.allow_switch()
                {
                    *switch_type = format!("switch_{}", ty.declared_name());
                }
                format_expr(expr, None, names, registry, locals, canonical);
                for case in cases {
                    for value in &mut case.values {
                        format_expr(value, hint, names, registry, locals, canonical);
                    }
                    format_body(&mut case.body, names, registry, locals, returns, canonical);
                }
                if let Some(body) = default {
                    format_body(body, names, registry, locals, returns, canonical);
                }
            }
            _ => {}
        }
    }
}

pub fn format_literals(
    script: &mut ScriptDeclaration,
    names: &dyn Names,
    registry: &SymbolRegistry,
    canonical: bool,
) {
    let mut locals = SymbolTable::new();
    for param in &script.params {
        locals.define(
            param.name.clone(),
            SymbolKind::ScriptParam {
                param_type: param.param_type,
                slot: 0,
            },
        );
    }
    format_body(
        &mut script.body,
        names,
        registry,
        &mut locals,
        &script.return_types,
        canonical,
    );
}
