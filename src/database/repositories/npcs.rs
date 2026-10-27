

use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct NpcTemplateRow {
    pub guid: u32,
    pub display_name: String,
    pub model_id: u32,
    pub texture_alias: String,
    pub scale: f32,
    pub weapon_adr: String,
    pub wield_type: u32,
    pub max_health: u32,
    pub attack_damage_min: u32,
    pub attack_damage_max: u32,
    pub aggro_radius: f32,
    pub attack_range: f32,
    pub leash_radius: f32,
    pub attack_cooldown_millis: u32,
    pub move_speed: f32,
    pub respawn_seconds: u32,
    pub projectile_model_id: u32,
    pub projectile_effect_id: u32,
    pub projectile_speed: f32,
    pub projectile_scale: f32,
    pub projectile_hit_effect_id: u32,
    pub attack_animation_id: i32,
    pub muzzle_flash_effect_id: u32,

    #[allow(dead_code)]
    pub is_hostile: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NpcSpawnPointRow {
    pub id: u32,
    pub npc_template_guid: u32,
    pub zone_template_guid: u32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pos_w: f32,
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub rot_w: f32,
}

pub struct NpcsRepository {
    api: ApiClient,
}

impl NpcsRepository {
    pub async fn fetch_ambient_spawn_points(&self) -> Result<Vec<AmbientNpcPlacementRow>, PersistenceError> {

        self.api.get_opt("/v1/npcs/ambient-spawn-points").await?
            .ok_or_else(|| PersistenceError::api("Missing ambient NPC API endpoint"))
    }

    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_templates(&self) -> Result<Vec<NpcTemplateRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/npcs/templates")
            .await?
            .unwrap_or_default())
    }

    pub async fn fetch_spawn_points(&self) -> Result<Vec<NpcSpawnPointRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/npcs/spawn-points")
            .await?
            .unwrap_or_default())
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct AmbientNpcPlacementRow {
    pub id: u32,
    pub template_key: String,
    pub zone_template_guid: u32,
    pub model_id: u32,
    pub name_id: u32,
    pub texture_alias: String,
    pub scale: f32,
    pub behavior_json: String,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pos_w: f32,
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub rot_w: f32,
    pub replaces_legacy_index: Option<u16>,
}
