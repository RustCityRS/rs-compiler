use crate::symbol::SymbolRegistry;
use crate::types::Type;
use std::collections::{HashMap, HashSet};
use std::{fs, io};

#[derive(Default)]
pub(super) struct ReferenceGroups {
    enums: HashMap<Vec<i32>, HashSet<Type>>,
    sprite_hashes: HashMap<i32, i32>,
    hashes: HashSet<i32>,
}

impl ReferenceGroups {
    pub(super) fn load(registry: &SymbolRegistry) -> io::Result<Self> {
        let mut groups = Self::default();
        for path in &registry.client_reference_files {
            let input = fs::read_to_string(path)?;
            if path.extension().is_some_and(|ext| ext == "hashes") {
                for line in input.lines() {
                    if let Some((id, hash)) = line.split_once('=')
                        && let (Ok(id), Ok(hash)) = (id.parse(), hash.parse())
                    {
                        groups.sprite_hashes.insert(id, hash);
                        if hash != -1 {
                            groups.hashes.insert(hash);
                        }
                    }
                }
            } else {
                let lines: Vec<_> = input.lines().map(str::trim).collect();
                for group in lines.split(|line| line.starts_with('[')) {
                    groups.add_enum(group, registry);
                }
            }
        }
        Ok(groups)
    }

    fn add_enum(&mut self, group: &[&str], registry: &SymbolRegistry) {
        let Some(ty) = group
            .iter()
            .find_map(|line| line.strip_prefix("outputtype=").and_then(Type::from_name))
        else {
            return;
        };
        if ty.default_return_value() != -1 || crate::typechecker::is_value_type(ty) {
            return;
        }
        let mut ids = Vec::new();
        for value in group.iter().filter_map(|line| line.strip_prefix("val=")) {
            let Some((_, name)) = value.split_once(',') else {
                return;
            };
            let Some(id) = registry.lookup_entity_id_typed(name.trim(), ty) else {
                return;
            };
            ids.push(id);
        }
        ids.sort_unstable();
        ids.dedup();
        if ids.len() > 1 {
            self.enums.entry(ids).or_default().insert(ty);
        }
    }

    // Variants with consecutive suffixes have consecutive archive name hashes,
    // even when their group IDs are scattered.
    fn sprite_series(&self, ids: &[i32]) -> bool {
        if ids.len() < 3 {
            return false;
        }
        let Some(mut hashes) = ids
            .iter()
            .map(|id| self.sprite_hashes.get(id).copied())
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        hashes.sort_unstable();
        hashes
            .windows(2)
            .all(|pair| pair[0].checked_add(1) == Some(pair[1]))
    }

    pub(super) fn related_sprites(&self, a: i32, b: i32) -> bool {
        let (Some(&a), Some(&b)) = (self.sprite_hashes.get(&a), self.sprite_hashes.get(&b)) else {
            return false;
        };
        a != b && (a.min(b)..=a.max(b)).all(|hash| self.hashes.contains(&hash))
    }

    pub(super) fn match_ids(&self, ids: &[i32], types: &mut HashSet<Type>) {
        if let Some(matches) = self.enums.get(ids) {
            types.extend(matches);
        }
        if self.sprite_series(ids) {
            types.insert(Type::Graphic);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clientscript::{self, decompile::inference};
    use std::path::Path;

    #[test]
    fn a_complete_set_of_typed_arguments_can_identify_switch_keys() {
        let mut registry = SymbolRegistry::new();
        registry.register_command("draw".into(), 81, vec![Type::Obj], vec![]);
        registry.register_game_var("selected".into(), Type::Int, 1, "varp".into());
        let scripts = [
            "[proc,row](int $id) draw($id);",
            "[proc,menu] ~row(23); ~row(51);\n\
             switch_int (%selected) { case 51 : return; case 23 : return; }",
            "[proc,partial](int $key) ~row(23); ~row(51); ~row(77);\n\
             switch_int ($key) { case 51 : return; case 23 : return; }",
            "[proc,counter](int $i) ~row(23); ~row(51); $i = calc($i + 1);\n\
             switch_int ($i) { case 51 : return; case 23 : return; }",
        ];
        let files = scripts
            .iter()
            .enumerate()
            .map(|(id, text)| {
                (
                    id as u32,
                    clientscript::parse(text, Path::new("test.cs2")).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let (types, vars) = inference::infer(&files, &[], &registry, &ReferenceGroups::default());
        assert_eq!(vars, [("selected".to_string(), Type::Obj)]);
        assert_eq!(types[&2].params, [Type::Int]);
        assert_eq!(types[&3].params, [Type::Int]);
    }

    #[test]
    fn unused_literals_need_local_and_independent_reference_evidence() {
        let mut registry = SymbolRegistry::new();
        for (command, ty) in [
            ("draw", Type::Graphic),
            ("choose", Type::Enum),
            ("show", Type::Component),
            ("paint", Type::Colour),
        ] {
            registry.register_command(command.into(), 85, vec![ty], vec![]);
        }
        registry.components.insert("panel:button".into(), 65538);
        registry.components.insert("other:button".into(), 131074);
        registry.components.insert("panel:anchor".into(), 65537);
        registry.components.insert("panel:label".into(), 65540);
        let mut groups = ReferenceGroups {
            sprite_hashes: HashMap::from([(20, 100), (23, 101), (41, 102), (45, 104)]),
            ..Default::default()
        };
        groups.hashes.extend(groups.sprite_hashes.values().copied());

        let scripts = [
            "[proc,refs] draw(41); draw(45); choose(72); choose(41);",
            "[proc,icons] def_int $before = 41; def_int $anchor = 20; def_int $after = 41;
             def_int $gap = 45; def_int $unseen = 23; def_int $used = 41; def_int $changed = 41;
             draw($anchor); $changed = 1; if ($used > 0) { return; }",
            "[proc,alone] def_int $plain = 41;",
            "[proc,buttons] def_int $button = 65538; def_int $missing = 65539;
             def_int $unrelated = 131074; show(panel:anchor);",
            "[proc,options] def_int $middle = 72; choose(71); choose(73);",
            "[proc,overlap] def_int $plain = 41; draw(20); choose(40); choose(42);",
            "[proc,exact] def_int $icon = 45; draw(45);",
            "[proc,unrelated]()(int) return(65537); return(-1);",
            "[proc,tint] def_int $rgb = 65540; show(panel:anchor); paint(65540);",
        ];
        let files = scripts
            .iter()
            .enumerate()
            .map(|(id, text)| {
                (
                    id as u32,
                    clientscript::parse(text, Path::new("test.cs2")).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let (types, _) = inference::infer(&files, &[], &registry, &groups);
        let icons = &types[&1].locals;
        for name in ["before", "anchor", "after"] {
            assert_eq!(icons[name], Type::Graphic);
        }
        for name in ["gap", "unseen", "used", "changed"] {
            assert_eq!(icons[name], Type::Int);
        }
        assert_eq!(types[&2].locals["plain"], Type::Int);
        assert_eq!(types[&3].locals["button"], Type::Component);
        assert_eq!(types[&3].locals["missing"], Type::Int);
        assert_eq!(types[&3].locals["unrelated"], Type::Int);
        assert_eq!(types[&4].locals["middle"], Type::Enum);
        assert_eq!(types[&5].locals["plain"], Type::Int);
        assert_eq!(types[&6].locals["icon"], Type::Graphic);
        assert_eq!(types[&7].returns, [Type::Int]);
        assert_eq!(types[&8].locals["rgb"], Type::Colour);
    }

    #[test]
    fn reference_types_need_unambiguous_cache_evidence() {
        let mut registry = SymbolRegistry::new();
        for (name, ty) in [("item", Type::Obj), ("image", Type::Graphic)] {
            registry.register_command(name.into(), 85, vec![ty], vec![]);
            registry.register_entity_id(format!("{name}_id"), ty, 42);
        }
        registry.register_entity_id("first".into(), Type::Npc, 12);
        registry.register_entity_id("second".into(), Type::Npc, 24);

        let mut groups = ReferenceGroups::default();
        groups.add_enum(
            &["outputtype=npc", "val=0,second", "val=1,first"],
            &registry,
        );
        groups.sprite_hashes = HashMap::from([(20, 123), (30, 125), (40, 124), (50, 129)]);

        let scripts = [
            "[proc,typed] item(item_id); image(image_id);",
            "[proc,ambiguous]()(int) return(42); return(-1);",
            "[proc,from_enum](int $n)(int) if ($n = 1) { return(12); } return(24); return(-1);",
            "[proc,partial]()(int) return(12); return(-1);",
            "[proc,series](int $n)(int) if ($n = 1) { return(20); } if ($n = 2) { return(40); } return(30); return(-1);",
            "[proc,gap](int $n)(int) if ($n = 1) { return(20); } if ($n = 2) { return(50); } return(30); return(-1);",
            "[proc,number](int $n)(int) if ($n = 1) { return(12); } return(24); return(0);",
        ];
        let mut files = scripts
            .iter()
            .enumerate()
            .map(|(id, text)| {
                (
                    id as u32,
                    clientscript::parse(text, Path::new("test.cs2")).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let (types, _) = inference::infer(&files, &[], &registry, &groups);
        for id in [1, 3, 5, 6] {
            assert_eq!(types[&id].returns, [Type::Int]);
        }
        assert_eq!(types[&2].returns, [Type::Npc]);
        assert_eq!(types[&4].returns, [Type::Graphic]);

        for text in [
            "[proc,use_gift] item(~gift);",
            "[proc,gift]()(int) return(84); return(-1);",
        ] {
            files.push((
                files.len() as u32,
                clientscript::parse(text, Path::new("gift.cs2")).unwrap(),
            ));
        }
        let (types, _) = inference::infer(&files, &[], &registry, &groups);
        assert_eq!(types[&1].returns, [Type::Obj]);
    }
}
