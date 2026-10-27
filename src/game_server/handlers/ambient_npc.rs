
use std::collections::{BTreeSet, HashMap};

use crate::{database::repositories::npcs::AmbientNpcPlacementRow, game_server::packets::item::WieldType};
use super::{character::{AmbientNpcConfig, CharacterType, NpcTemplate}, unique_guid::DATABASE_AMBIENT_NPC_DISCRIMINANT};

pub fn build_template(row: &AmbientNpcPlacementRow) -> Result<NpcTemplate, String> {
    let index = u16::try_from(row.id).map_err(|_| "Ambient placement ID exceeds u16")?;
    u8::try_from(row.zone_template_guid).map_err(|_| "Ambient zone exceeds u8")?;
    if !row.scale.is_finite() || row.scale <= 0.0 ||
        [row.pos_x,row.pos_y,row.pos_z,row.pos_w,row.rot_x,row.rot_y,row.rot_z,row.rot_w].iter().any(|v| !v.is_finite()) {
        return Err("Invalid ambient transform".into());
    }
    let mut value: serde_json::Value = serde_json::from_str(&row.behavior_json).map_err(|e| e.to_string())?;
    let object = value.as_object_mut().ok_or("Ambient behavior must be a JSON object")?;

    for (key, value) in [
        ("model_id", serde_json::json!(row.model_id)),
        ("name_id", serde_json::json!(row.name_id)),
        ("texture_alias", serde_json::json!(row.texture_alias)),
        ("scale", serde_json::json!(row.scale)),
        ("pos", serde_json::json!({"x":row.pos_x,"y":row.pos_y,"z":row.pos_z,"w":row.pos_w})),
        ("rot", serde_json::json!({"x":row.rot_x,"y":row.rot_y,"z":row.rot_z,"w":row.rot_w})),
    ] { object.insert(key.into(), value); }
    let config: AmbientNpcConfig = serde_json::from_value(value).map_err(|e| format!("{}: {e}",row.template_key))?;
    validate_procedures(&config)?;
    if config.behavior.orb_credits.is_some_and(|n| !matches!(n, 25 | 100)) {
        return Err("Orb reward must be 25 or 100 credits".into());
    }
    if config.behavior.possible_positions.iter().any(|p| [p.x,p.y,p.z,p.w].iter().any(|n| !n.is_finite())) {
        return Err("Invalid random ambient position".into());
    }
    if let Some(month) = config.behavior.active_month_utc {
        if !(1..=12).contains(&month) || !config.base_npc.tickable_procedures.is_empty() {
            return Err("Seasonal ambient content needs a month in 1..12 and no competing procedures".into());
        }
    }
    let base = &config.base_npc;
    Ok(NpcTemplate {
        key: base.key.clone(), discriminant: DATABASE_AMBIENT_NPC_DISCRIMINANT,
        index, pos: base.pos, rot: base.rot, scale: base.scale,
        animation_id: base.active_animation_slot, mount_id: None,
        cursor: base.cursor, interact_radius: base.interact_radius,
        auto_interact_radius: base.auto_interact_radius.unwrap_or(0.0),
        move_to_interact_offset: base.move_to_interact_offset,
        wield_type: WieldType::None, tickable_procedures: base.tickable_procedures.clone(),
        first_possible_procedures: base.first_possible_procedures.clone(),
        synchronize_with: base.synchronize_with.clone(), is_spawned: base.is_spawned,
        character_type: CharacterType::AmbientNpc(config.into()),
    })
}

fn validate_procedures(config: &AmbientNpcConfig) -> Result<(), String> {
    let procedures = &config.base_npc.tickable_procedures;
    for (key, procedure) in procedures {
        if procedure.steps.is_empty() || procedure.steps.iter().any(|s| s.duration_millis == 0) {
            return Err(format!("Ambient procedure {key} needs nonzero-duration steps"));
        }
        if !procedure.next_possible_procedures.is_empty() {
            if !procedure.next_possible_procedures.iter().any(|p| p.weight > 0) {
                return Err(format!("Ambient procedure {key} has no weighted successor"));
            }
            for next in &procedure.next_possible_procedures {
                if !procedures.contains_key(&next.procedure) { return Err(format!("Unknown ambient procedure {}",next.procedure)); }
            }
        }
    }
    let initial = &config.base_npc.first_possible_procedures;
    if !procedures.is_empty() && if initial.is_empty() {
        !procedures.values().any(|p| p.reference.weight > 0)
    } else {
        initial.iter().any(|key| !procedures.contains_key(key)) || !initial.iter().any(|key| procedures.get(key).is_some_and(|p| p.reference.weight > 0))
    } { return Err("Invalid initial ambient procedure selection".into()); }
    if let Some(interactions) = &config.procedure_on_interact {
        if !interactions.iter().any(|p| p.weight > 0) || interactions.iter().any(|p| !procedures.contains_key(&p.procedure)) {
            return Err("Invalid ambient interaction procedure selection".into());
        }
    }
    Ok(())
}

pub fn build_templates(rows: &[AmbientNpcPlacementRow]) -> Result<Vec<NpcTemplate>, String> {
    let templates: Vec<_> = rows.iter().map(build_template).collect::<Result<_,_>>()?;
    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut replacements = BTreeSet::new();
    for (row, template) in rows.iter().zip(&templates) {
        if !ids.insert(row.id) { return Err(format!("Duplicate ambient placement {}",row.id)); }
        if let Some(key) = &template.key {
            if !keys.insert((row.zone_template_guid, key.clone())) { return Err(format!("Duplicate ambient key {key}")); }
        }
        if let Some(index) = row.replaces_legacy_index {
            if !replacements.insert((row.zone_template_guid,index)) { return Err("Duplicate legacy ambient replacement".into()); }
        }
    }
    let mut dependencies = HashMap::new();
    for (row,template) in rows.iter().zip(&templates) {
        if let Some(key) = &template.synchronize_with {
            if !keys.contains(&(row.zone_template_guid,key.clone())) { return Err(format!("Unknown ambient synchronization key {key}")); }
            if let Some(own_key) = &template.key { dependencies.insert((row.zone_template_guid,own_key.clone()),key.clone()); }
        }
    }
    for start in dependencies.keys() {
        let mut visited = BTreeSet::new();
        let mut current = start.clone();
        while let Some(next) = dependencies.get(&current) {
            if !visited.insert(current.clone()) { return Err("Ambient synchronization cycle".into()); }
            current = (current.0,next.clone());
        }
    }
    Ok(templates)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows() -> Vec<AmbientNpcPlacementRow> {
        serde_json::from_str(include_str!("../../../tests/data/temple_ambient.json")).unwrap()
    }
    #[test]
    fn halloween_catalog_and_game_destinations_are_complete() {
        use super::super::minigame::{load_all_minigames, MinigameType};
        let rows: Vec<AmbientNpcPlacementRow> = serde_json::from_str(include_str!("../../../tests/data/halloween_ambient.json")).unwrap();
        assert_eq!(rows.len(), 22);
        assert_eq!(rows.iter().filter(|r| r.zone_template_guid == 24).count(), 18);
        let templates = build_templates(&rows).unwrap();
        let config_dir = std::path::Path::new("config");
        let games = load_all_minigames(config_dir).unwrap_or_else(|_| panic!("Seasonal games must parse"));
        let (zones, _, _) = super::super::zone::load_zones(config_dir).unwrap_or_else(|_| panic!("Seasonal zones must parse"));
        let mut seasonal = 0;
        let mut launchers = 0;
        for template in templates {
            let CharacterType::AmbientNpc(npc) = template.character_type else { panic!(); };
            if npc.behavior.active_month_utc == Some(10) { seasonal += 1; }
            if let Some(group) = npc.behavior.minigame_stage_group_guid {
                launchers += 1;
                let stage_id = match group { 69 => 12031, 123 => 32015, _ => panic!("Unknown Halloween group") };
                let stage = games.stage_config(group, stage_id).unwrap();
                let zone = zones.get(&stage.stage_config.zone_template_guid()).unwrap();
                assert!(zone.is_minigame);
                match stage.stage_config.minigame_type() {
                    MinigameType::Flash { game_swf_name, .. } => assert_eq!(game_swf_name, "r2halloween.swf"),
                    MinigameType::SaberDuel { config } => {
                        assert_eq!(config.ai.model_id, 2567);
                        assert_eq!(stage.stage_config.zone_template_guid(), 214);
                    }
                    _ => panic!("Wrong Halloween game type"),
                }
            }
        }
        assert_eq!((seasonal, launchers), (12, 2));
        let mut all = self::rows();
        all.extend(rows);
        build_templates(&all).unwrap();
    }

    #[test]
    fn halloween_uses_utc_october_boundaries_each_year() {
        use super::super::character::active_in_month;
        for (date, expected) in [
            ("2026-09-30T23:59:59Z", false), ("2026-10-01T00:00:00Z", true),
            ("2026-10-31T23:59:59Z", true), ("2026-11-01T00:00:00Z", false),
            ("2027-10-01T00:00:00Z", true), ("2027-11-01T00:00:00Z", false),
        ] {
            let date = chrono::DateTime::parse_from_rfc3339(date).unwrap().with_timezone(&chrono::Utc);
            assert_eq!(active_in_month(Some(10), date), expected);
            assert!(active_in_month(None, date));
        }
    }

    #[test]
    fn orb_catalog_keeps_controllers_rewards_and_all_candidate_positions() {
        let rows: Vec<AmbientNpcPlacementRow> = serde_json::from_str(include_str!("../../../tests/data/lifeday_orbs.json")).unwrap();
        assert_eq!(rows.len(),43);
        assert_eq!(rows.iter().filter(|r|r.zone_template_guid==24).count(),32);
        let templates = build_templates(&rows).unwrap();
        let mut amounts = Vec::new();
        for zone in [24,25] {
            let entries: Vec<_> = rows.iter().zip(&templates).filter(|(r,_)|r.zone_template_guid==zone).collect();
            let keys: HashMap<_,_> = entries.iter().filter_map(|(_,t)|t.key.as_ref().map(|k|(k,t.guid(zone as u64)))).collect();
            for (_,t) in entries {
                let mut character = t.to_character(zone as u64,&keys);
                assert!(!character.stats.is_spawned);
                let CharacterType::AmbientNpc(npc) = &character.stats.character_type else { panic!(); };
                assert_eq!(npc.behavior.active_month_utc,None);
                if let Some(amount) = npc.behavior.orb_credits {
                    amounts.push(amount);
                    let positions = npc.behavior.possible_positions.clone();
                    assert!(!positions.is_empty());
                    let old_id = npc.behavior.orb_claim_id;
                    character.set_tickable_procedure_if_exists("spawn".into(), std::time::Instant::now());
                    character.tick(std::time::Instant::now(),&[],&Default::default(),&Default::default(),&Default::default(),&Default::default());
                    assert!(character.stats.is_spawned);
                    assert!(positions.iter().any(|p|p.x==character.stats.pos.x && p.y==character.stats.pos.y && p.z==character.stats.pos.z));
                    let CharacterType::AmbientNpc(npc) = &character.stats.character_type else { panic!(); };
                    assert_ne!(old_id,npc.behavior.orb_claim_id);
                } else { assert!(!npc.base_npc.visible); }
            }
        }
        assert_eq!(amounts.iter().filter(|n|**n==25).count(),31);
        assert_eq!(amounts.iter().filter(|n|**n==100).count(),5);
        let mut all = self::rows();
        all.extend(serde_json::from_str::<Vec<AmbientNpcPlacementRow>>(include_str!("../../../tests/data/halloween_ambient.json")).unwrap());
        all.extend(rows);
        assert_eq!(build_templates(&all).unwrap().len(),199);
    }
    #[test]
    fn temple_catalog_builds_noncombat_characters_without_guid_collisions() {
        let rows = rows();
        assert_eq!(rows.len(),134);
        assert_eq!(rows.iter().filter(|r|r.zone_template_guid==24).count(),113);
        assert_eq!(rows.iter().filter(|r|r.replaces_legacy_index.is_some()).count(),7);
        let templates = build_templates(&rows).unwrap();
        for zone in [24,25] {
            let entries: Vec<_> = rows.iter().zip(&templates).filter(|(r,_)|r.zone_template_guid==zone).collect();
            let keys: HashMap<_,_> = entries.iter().filter_map(|(_,t)|t.key.as_ref().map(|k|(k,t.guid(zone as u64)))).collect();
            let mut guids = BTreeSet::new();
            for (_, template) in entries {
                let character = template.to_character(zone as u64,&keys);
                assert!(matches!(character.stats.character_type,CharacterType::AmbientNpc(_)));
                assert!(guids.insert(template.guid(zone as u64)));
            }
        }
    }
    #[test]
    fn malformed_catalog_is_rejected_before_zone_changes() {
        let mut rows = rows();
        rows[0].id = 65536;
        assert!(build_templates(&rows).is_err());
        rows[0].id = rows[1].id;
        assert!(build_templates(&rows).is_err());
        rows[0].id = 1000;
        rows[0].behavior_json = r#"{"synchronize_with":"missing"}"#.into();
        assert!(build_templates(&rows).is_err());
    }

    #[test]
    fn existing_zone_yaml_and_legacy_replacements_remain_compatible() {
        let (mut zones, _, _) = super::super::zone::load_zones(std::path::Path::new("config"))
            .unwrap_or_else(|_| panic!("Existing zone config no longer loads"));
        let rows = rows();
        let templates = build_templates(&rows).unwrap();
        for (row, template) in rows.iter().zip(templates) {
            let zone = zones.get_mut(&(row.zone_template_guid as u8)).unwrap();
            if let Some(index) = row.replaces_legacy_index {
                assert!(zone.replace_legacy_ambient(index));
                assert!(!zone.replace_legacy_ambient(index));
            }
            zone.push_character_template(template);
        }
    }
}
