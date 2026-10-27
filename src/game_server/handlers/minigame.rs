use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Error, ErrorKind, Read},
    iter,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use byteorder::ReadBytesExt;
use evalexpr::{context_map, eval_with_context, Value};
use num_enum::TryFromPrimitive;
use packet_serialize::DeserializePacket;
use rand::{seq::SliceRandom, thread_rng};
use serde::{de::IgnoredAny, Deserialize};

use crate::{
    debug,
    game_server::{
        handlers::character::MinigameStatus,
        packets::{
            chat::{ActionBarTextColor, SendStringId},
            client_update::{
                AddItems, AddItemsData, EquipItem, UnequipItem, UpdateCredits,
                UpdateProfileExperience,
            },
            command::StartFlashGame,
            item::{Attachment, EquipmentSlot, Item, MarketData},
            minigame::{
                ActiveMinigameCreationResult, ActiveMinigameEndScore, CreateActiveMinigame,
                CreateMinigameStageGroupInstance, EndActiveMinigame, FlashPayload,
                LeaveActiveMinigame, MinigameDefinitions, MinigameHeader, MinigameOpCode,
                MinigamePortalCategory, MinigamePortalEntry, MinigameStageDefinition,
                MinigameStageGroupDefinition, MinigameStageGroupLink, MinigameStageInstance,
                RequestCancelActiveMinigame, RequestCreateActiveMinigame,
                RequestMinigameStageGroupInstance, RequestStartActiveMinigame, ScoreEntry,
                ScoreType, ShowStageInstanceSelect, StartActiveMinigame,
                UpdateActiveMinigameRewards,
            },
            saber_duel::{
                SaberDuelKeypressEvent, SaberDuelOpCode, SaberDuelRequestApplyForcePower,
            },
            saber_strike::{SaberStrikeOpCode, SaberStrikeStageData},
            tunnel::TunneledPacket,
            ui::ExecuteScriptWithStringParams,
            GamePacket, RewardBundle,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info, teleport_to_zone, ConfigError,
};

use super::{
    character::{Character, CharacterType, MinigameMatchmakingGroup, Player, PreviousLocation},
    guid::{GuidTableIndexer, IndexedGuid},
    item::SABER_ITEM_TYPE,
    lock_enforcer::{
        CharacterLockRequest, CharacterTableReadHandle, CharacterTableWriteHandle,
        MinigameDataLockRequest, MinigameDataTableWriteHandle, ZoneTableWriteHandle,
    },
    login::{level_and_progress_for_total_xp, rank_rewards_crossed},
    saber_strike::process_saber_strike_packet,
    unique_guid::{player_guid, shorten_player_guid},
};

#[derive(Clone, Debug)]
pub struct MinigameCountdown {
    next_event: Option<Instant>,
    paused: bool,
    paused_remaining: Duration,
}

impl MinigameCountdown {
    pub fn new() -> Self {
        MinigameCountdown {
            next_event: None,
            paused: false,
            paused_remaining: Duration::ZERO,
        }
    }

    pub fn new_with_event(duration: Duration) -> Self {
        MinigameCountdown {
            next_event: Some(Instant::now() + duration),
            paused: false,
            paused_remaining: Duration::ZERO,
        }
    }

    pub fn update_timer(&mut self, _now: Instant) {}

    pub fn time_until_next_event(&self, now: Instant) -> Duration {
        if self.paused {
            return self.paused_remaining;
        }

        match self.next_event {
            Some(event_time) => event_time.saturating_duration_since(now),
            None => Duration::MAX,
        }
    }

    pub fn schedule_event(&mut self, duration: Duration, now: Instant) {
        if self.paused {
            self.paused_remaining = duration;
        } else {
            self.next_event = Some(now + duration);
        }
    }

    pub fn pause_or_resume(&mut self, pause: bool) {
        let now = Instant::now();
        if pause && !self.paused {
            self.paused_remaining = self.time_until_next_event(now);
            self.paused = true;
        } else if !pause && self.paused {
            self.next_event = Some(now + self.paused_remaining);
            self.paused = false;
        }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }
}

#[derive(Clone, Debug)]
pub struct MinigameStopwatch {
    start_time: Option<Instant>,
    elapsed_before_pause: Duration,
    paused: bool,
}

impl MinigameStopwatch {
    pub fn new(start_time: Option<Instant>) -> Self {
        MinigameStopwatch {
            start_time,
            elapsed_before_pause: Duration::ZERO,
            paused: start_time.is_none(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        if self.paused {
            return self.elapsed_before_pause;
        }

        match self.start_time {
            Some(start) => {
                Instant::now().saturating_duration_since(start) + self.elapsed_before_pause
            }
            None => self.elapsed_before_pause,
        }
    }

    pub fn pause_or_resume(&mut self, pause: bool) {
        if pause && !self.paused {
            if let Some(start) = self.start_time {
                self.elapsed_before_pause += Instant::now().saturating_duration_since(start);
            }
            self.start_time = None;
            self.paused = true;
        } else if !pause && self.paused {
            self.start_time = Some(Instant::now());
            self.paused = false;
        }
    }
}

#[derive(Debug, Default)]
pub struct MinigameRemovePlayerResult {
    pub broadcasts: Vec<Broadcast>,
    pub characters_to_remove: Vec<u64>,
    pub end_game_for_all: bool,
}

#[derive(Clone)]
pub struct PlayerStageStats {
    pub completed: bool,
    pub high_score: i32,
}

#[derive(Clone, Default)]
pub struct PlayerMinigameStats {
    stage_guid_to_stats: BTreeMap<i32, PlayerStageStats>,

    stage_unlock_overrides: BTreeMap<i32, bool>,
    trophy_stats: BTreeMap<i32, i32>,
}

impl PlayerMinigameStats {
    pub fn complete(&mut self, stage_guid: i32, score: i32) {
        self.stage_guid_to_stats
            .entry(stage_guid)
            .and_modify(|entry| {
                entry.completed = true;
                entry.high_score = score.max(entry.high_score);
            })
            .or_insert_with(|| PlayerStageStats {
                completed: true,
                high_score: score,
            });
    }

    pub fn from_db_rows(
        score_rows: impl IntoIterator<Item = (i32, i64)>,
        stage_rows: impl IntoIterator<Item = (i32, bool, Option<bool>)>,
    ) -> Self {
        let mut stage_guid_to_stats: BTreeMap<i32, PlayerStageStats> = BTreeMap::new();
        let mut stage_unlock_overrides: BTreeMap<i32, bool> = BTreeMap::new();

        for (stage_guid, high_score) in score_rows {
            stage_guid_to_stats.insert(
                stage_guid,
                PlayerStageStats {
                    completed: false,
                    high_score: high_score.try_into().unwrap_or(i32::MAX),
                },
            );
        }
        for (stage_guid, is_completed, is_unlocked_override) in stage_rows {
            stage_guid_to_stats
                .entry(stage_guid)
                .and_modify(|entry| {
                    entry.completed = is_completed;
                })
                .or_insert(PlayerStageStats {
                    completed: is_completed,
                    high_score: 0,
                });
            if let Some(unlocked) = is_unlocked_override {
                stage_unlock_overrides.insert(stage_guid, unlocked);
            }
        }

        Self {
            stage_guid_to_stats,
            stage_unlock_overrides,
            trophy_stats: BTreeMap::new(),
        }
    }

    pub fn iter_stage_scores(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.stage_guid_to_stats
            .iter()
            .map(|(guid, stats)| (*guid, stats.high_score))
    }

    pub fn has_completed(&self, stage_guid: i32) -> bool {
        self.stage_guid_to_stats
            .get(&stage_guid)
            .map(|stats| stats.completed)
            .unwrap_or(false)
    }

    pub fn unlock_override(&self, stage_guid: i32) -> Option<bool> {
        self.stage_unlock_overrides.get(&stage_guid).copied()
    }

    pub fn update_trophy_progress(&mut self, trophy_guid: i32, delta: i32) {
        self.trophy_stats
            .entry(trophy_guid)
            .and_modify(|value| {
                *value = value.saturating_add(delta);
            })
            .or_insert(delta);
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageLocator {
    #[serde(default)]
    pub comment: IgnoredAny,
    pub stage_group_guid: i32,
    pub stage_guid: i32,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum FlashMinigameType {
    FleetCommander,
    ForceConnection,
    DailySpin {
        buckets: Vec<super::daily::DailySpinRewardBucket>,
    },
    DailyHolocron,
    DailyTrivia {
        questions_per_game: u8,
        score_per_question: i32,
        bonus_timer_start_delay_seconds: u16,
        bonus_seconds_per_question: u16,
        score_per_bonus_second_remaining: i32,
        consecutive_days_for_daily_double: u32,
        question_bank: Vec<super::daily::DailyTriviaQuestionConfig>,
    },
    #[default]
    Simple,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum MinigameType {
    Flash {
        game_swf_name: String,
        #[serde(default)]
        game_type: FlashMinigameType,
    },
    SaberStrike {
        saber_strike_stage_id: u32,
    },
    SaberDuel {
        #[serde(flatten)]
        config: Box<super::saber_duel::SaberDuelConfig>,
    },

    CombatZone,
    CardAssault,
}

#[non_exhaustive]
#[derive(Clone, Default)]
pub enum MinigameTypeData {
    #[default]
    Empty,
    SaberStrike {
        obfuscated_score: i32,
    },
    Daily {
        game: Box<super::daily::DailyGame>,
    },
}

impl MinigameTypeData {
    pub fn from_minigame_type(
        value: &MinigameType,
        player: u32,
        group: MinigameMatchmakingGroup,
    ) -> Self {
        match value {
            MinigameType::Flash { game_type, .. } => match game_type {
                FlashMinigameType::DailySpin { .. }
                | FlashMinigameType::DailyHolocron
                | FlashMinigameType::DailyTrivia { .. } => MinigameTypeData::Daily {
                    game: Box::new(super::daily::DailyGame::new(game_type.clone(), group)),
                },
                _ => MinigameTypeData::default(),
            },
            MinigameType::SaberStrike { .. } => MinigameTypeData::SaberStrike {
                obfuscated_score: 0,
            },
            MinigameType::SaberDuel { .. } => MinigameTypeData::default(),
            MinigameType::CombatZone | MinigameType::CardAssault => MinigameTypeData::default(),
        }
    }
}

impl From<&MinigameType> for MinigameTypeData {
    fn from(value: &MinigameType) -> Self {
        match value {
            MinigameType::Flash { .. } => MinigameTypeData::default(),
            MinigameType::SaberStrike { .. } => MinigameTypeData::SaberStrike {
                obfuscated_score: 0,
            },
            MinigameType::SaberDuel { .. } => MinigameTypeData::default(),
            MinigameType::CombatZone | MinigameType::CardAssault => MinigameTypeData::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchmakingGroupStatus {
    Open,
    Closed,
}

pub type AccumulatedPlayerPackets = Vec<(u32, Vec<Vec<u8>>)>;

#[derive(Clone)]
pub enum MinigameReadiness {
    Matchmaking,

    InitialPlayersLoading(BTreeSet<u32>, AccumulatedPlayerPackets),
    Ready(Instant),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SharedMinigameDataTickableIndex {
    Tickable,
    NotTickable,
}
pub type SharedMinigameDataMatchmakingIndex = (MatchmakingGroupStatus, i32, Instant);

#[derive(Clone)]
pub struct SharedMinigameData {
    pub guid: MinigameMatchmakingGroup,
    pub readiness: MinigameReadiness,
    pub data: SharedMinigameTypeData,
}

impl SharedMinigameData {
    pub fn tick(&mut self, now: Instant) -> Vec<Broadcast> {
        self.data.tick(now)
    }

    pub fn characters(
        &self,
        instance_guid: u64,
        game_server: &GameServer,
    ) -> Result<Vec<Character>, ProcessPacketError> {
        self.data.characters(instance_guid, game_server)
    }

    pub fn remove_player(
        &self,
        player: u32,
        minigame_status: &mut MinigameStatus,
    ) -> Result<MinigameRemovePlayerResult, ProcessPacketError> {
        self.data.remove_player(player, minigame_status)
    }
}

impl
    IndexedGuid<
        MinigameMatchmakingGroup,
        SharedMinigameDataTickableIndex,
        SharedMinigameDataMatchmakingIndex,
    > for SharedMinigameData
{
    fn guid(&self) -> MinigameMatchmakingGroup {
        self.guid
    }

    fn index1(&self) -> SharedMinigameDataTickableIndex {
        match self.data {
            SharedMinigameTypeData::ForceConnection { .. }
            | SharedMinigameTypeData::SaberDuel { .. } => SharedMinigameDataTickableIndex::Tickable,
            _ => SharedMinigameDataTickableIndex::NotTickable,
        }
    }

    fn index2(&self) -> Option<SharedMinigameDataMatchmakingIndex> {
        let matchmaking_status = match self.readiness {
            MinigameReadiness::Matchmaking => MatchmakingGroupStatus::Open,
            _ => MatchmakingGroupStatus::Closed,
        };

        Some((
            matchmaking_status,
            self.guid.stage_guid,
            self.guid.creation_time,
        ))
    }
}

#[non_exhaustive]
#[derive(Clone, Default)]
pub enum SharedMinigameTypeData {
    FleetCommander {
        game: Box<super::fleet_commander::FleetCommanderGame>,
    },
    ForceConnection {
        game: Box<super::force_connection::ForceConnectionGame>,
    },
    SaberDuel {
        game: Box<super::saber_duel::SaberDuelGame>,
    },
    #[default]
    None,
}

impl SharedMinigameTypeData {
    pub fn from(
        minigame_type: &MinigameType,
        members: &[u32],
        group: MinigameMatchmakingGroup,
        difficulty: u32,
        start_pos: Option<crate::game_server::packets::Pos>,
    ) -> Self {
        let player1 = members[0];
        let player2 = members.get(1).cloned();

        match minigame_type {
            MinigameType::Flash { game_type, .. } => match game_type {
                FlashMinigameType::FleetCommander => SharedMinigameTypeData::FleetCommander {
                    game: Box::new(super::fleet_commander::FleetCommanderGame::new(
                        difficulty,
                        player1,
                        player2,
                        group.stage_guid,
                        group.stage_group_guid,
                    )),
                },
                FlashMinigameType::ForceConnection => SharedMinigameTypeData::ForceConnection {
                    game: Box::new(super::force_connection::ForceConnectionGame::new(
                        player1,
                        player2,
                        group.stage_guid,
                        group.stage_group_guid,
                    )),
                },
                _ => SharedMinigameTypeData::default(),
            },
            MinigameType::SaberStrike { .. } => SharedMinigameTypeData::default(),
            MinigameType::SaberDuel { config } => SharedMinigameTypeData::SaberDuel {
                game: Box::new(super::saber_duel::SaberDuelGame::new(
                    (**config).clone(),
                    player1,
                    player2,
                    group,
                    start_pos,
                )),
            },

            MinigameType::CombatZone | MinigameType::CardAssault => SharedMinigameTypeData::default(),
        }
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Broadcast> {
        match self {
            SharedMinigameTypeData::FleetCommander { game } => game.tick(now),
            SharedMinigameTypeData::ForceConnection { game } => game.tick(now),
            SharedMinigameTypeData::SaberDuel { game } => game.tick(now),
            SharedMinigameTypeData::None => Vec::new(),
        }
    }

    pub fn pause_or_resume(
        &mut self,
        sender: u32,
        pause: bool,
    ) -> Result<Vec<Broadcast>, ProcessPacketError> {
        match self {
            SharedMinigameTypeData::FleetCommander { game } => game.pause_or_resume(sender, pause),
            SharedMinigameTypeData::ForceConnection { game } => game.pause_or_resume(sender, pause),
            SharedMinigameTypeData::SaberDuel { game } => game.pause_or_resume(sender, pause),
            SharedMinigameTypeData::None => Ok(Vec::new()),
        }
    }

    pub fn characters(
        &self,
        instance_guid: u64,
        game_server: &GameServer,
    ) -> Result<Vec<Character>, ProcessPacketError> {
        match self {
            SharedMinigameTypeData::SaberDuel { game } => {
                game.characters(instance_guid, game_server)
            }
            _ => Ok(Vec::new()),
        }
    }

    pub fn remove_player(
        &self,
        player: u32,
        minigame_status: &mut MinigameStatus,
    ) -> Result<MinigameRemovePlayerResult, ProcessPacketError> {
        match self {
            SharedMinigameTypeData::FleetCommander { game } => {
                game.remove_player(player, minigame_status)
            }
            SharedMinigameTypeData::ForceConnection { game } => {
                game.remove_player(player, minigame_status)
            }
            SharedMinigameTypeData::SaberDuel { game } => {
                game.remove_player(player, minigame_status)
            }
            SharedMinigameTypeData::None => Ok(MinigameRemovePlayerResult::default()),
        }
    }

    pub fn default_saber_guids(&self) -> Option<(u32, u32, u32)> {
        match self {
            SharedMinigameTypeData::SaberDuel { game } => {
                let config = &game.config;
                Some((
                    config.default_primary_saber.hilt_item_guid,
                    config.default_primary_saber.shape_item_guid,
                    config.default_primary_saber.color_item_guid,
                ))
            }
            _ => None,
        }
    }
}

const CHALLENGE_LINK_NAME: &str = "challenge";
const GROUP_LINK_NAME: &str = "group";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinigameChallengeConfig {
    #[serde(default)]
    pub comment: IgnoredAny,
    pub guid: i32,
    pub name_id: u32,
    pub description_id: u32,
    pub min_players: u32,
    pub max_players: u32,
    pub start_sound_id: u32,
    pub required_item_guid: Option<u32>,
    pub members_only: bool,
    pub minigame_type: MinigameType,
    pub zone_template_guid: u8,
    pub score_to_credits_expression: String,
    #[serde(default = "default_score_to_battle_class_xp_expression")]
    pub score_to_battle_class_xp_expression: String,
    #[serde(default = "default_matchmaking_timeout_millis")]
    pub matchmaking_timeout_millis: u32,
    #[serde(alias = "single_player_stage")]
    pub single_player_stage_guid: Option<StageLocator>,
}

impl MinigameChallengeConfig {
    pub fn has_completed(&self, player: &Player) -> bool {
        player.minigame_stats.has_completed(self.guid)
    }

    pub fn unlocked(&self, player: &Player, base_stage_completed: bool) -> bool {
        if let Some(force) = player.minigame_stats.unlock_override(self.guid) {
            return force;
        }

        self.required_item_guid
            .map(|item_guid| player.inventory.contains(&item_guid))
            .unwrap_or(true)
            && base_stage_completed
            && (!self.members_only || player.member)
    }

    pub fn to_stage_definition(
        &self,
        portal_entry_guid: u32,
        base_stage: &MinigameCampaignStageConfig,
    ) -> MinigameStageDefinition {
        MinigameStageDefinition {
            guid: self.guid,
            portal_entry_guid,
            start_screen_name_id: self.name_id,
            start_screen_description_id: self.description_id,
            start_screen_icon_id: base_stage.start_screen_icon_id,
            difficulty: base_stage.difficulty,
            members_only: self.members_only,
            unknown8: 0,
            unknown9: "".to_string(),
            unknown10: 0,
            unknown11: 0,
            start_sound_id: self.start_sound_id,
            unknown13: "".to_string(),
            unknown14: 0,
            unknown15: 0,
            unknown16: 0,
        }
    }

    pub fn to_stage_instance(
        &self,
        portal_entry_guid: u32,
        player: &Player,
        base_stage: &MinigameStageInstance,
    ) -> MinigameStageInstance {
        MinigameStageInstance {
            stage_instance_guid: self.guid,
            portal_entry_guid,
            link_name: CHALLENGE_LINK_NAME.to_string(),
            short_name: "".to_string(),
            unlocked: self.unlocked(player, base_stage.completed),
            unknown6: 0,
            name_id: self.name_id,
            description_id: self.description_id,
            icon_id: base_stage.icon_id,
            parent_stage_instance_guid: base_stage.stage_instance_guid,
            members_only: self.members_only,
            unknown12: 0,
            background_swf: "".to_string(),
            min_players: self.min_players,
            max_players: self.max_players,
            stage_number: 0,
            required_item_id: 0,
            unknown18: 0,
            completed: self.has_completed(player),
            stage_group_instance_guid: base_stage.stage_group_instance_guid,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinigameCampaignStageConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub comment: IgnoredAny,
    pub guid: i32,
    pub active_month_utc: Option<u32>,
    pub name_id: u32,
    pub description_id: u32,
    pub stage_icon_id: u32,
    pub start_screen_icon_id: u32,
    pub min_players: u32,
    pub max_players: u32,
    pub difficulty: u32,
    #[serde(default)]
    pub start_sound_id: u32,
    #[serde(default = "default_true")]
    pub show_end_score_screen: bool,
    pub required_item_guid: Option<u32>,
    pub members_only: bool,
    #[serde(default = "default_true")]
    pub require_previous_completed: bool,
    pub link_name: String,
    pub short_name: String,
    pub minigame_type: MinigameType,
    #[serde(default)]
    pub zone_template_guid: u8,
    #[serde(default)]
    pub score_to_credits_expression: String,
    #[serde(default = "default_score_to_battle_class_xp_expression")]
    pub score_to_battle_class_xp_expression: String,
    #[serde(default = "default_matchmaking_timeout_millis")]
    pub matchmaking_timeout_millis: u32,
    #[serde(alias = "single_player_stage")]
    pub single_player_stage_guid: Option<StageLocator>,
    #[serde(default)]
    pub challenges: Vec<MinigameChallengeConfig>,

    #[serde(default)]
    pub display_stage_group_guid: Option<i32>,
}

impl MinigameCampaignStageConfig {
    pub fn has_completed(&self, player: &Player) -> bool {
        player.minigame_stats.has_completed(self.guid)
    }

    pub fn unlocked(&self, player: &Player, previous_completed: bool) -> bool {
        if !self.enabled { return false; }
        if !super::character::active_in_month(self.active_month_utc, chrono::Utc::now()) {
            return false;
        }
        if let Some(force) = player.minigame_stats.unlock_override(self.guid) {
            return force;
        }

        self.required_item_guid
            .map(|item_guid| player.inventory.contains(&item_guid))
            .unwrap_or(true)
            && (previous_completed || !self.require_previous_completed)
            && (!self.members_only || player.member)
    }

    pub fn to_stage_definition(&self, portal_entry_guid: u32) -> MinigameStageDefinition {
        MinigameStageDefinition {
            guid: self.guid,
            portal_entry_guid,
            start_screen_name_id: self.name_id,
            start_screen_description_id: self.description_id,
            start_screen_icon_id: self.start_screen_icon_id,
            difficulty: self.difficulty,
            members_only: self.members_only,
            unknown8: 0,
            unknown9: "".to_string(),
            unknown10: 0,
            unknown11: 0,
            start_sound_id: self.start_sound_id,
            unknown13: "".to_string(),
            unknown14: 0,
            unknown15: 0,
            unknown16: 0,
        }
    }

    pub fn to_stage_instance(
        &self,
        portal_entry_guid: u32,
        stage_number: u32,
        player: &Player,
        previous_completed: bool,
    ) -> MinigameStageInstance {
        MinigameStageInstance {
            stage_instance_guid: self.guid,
            portal_entry_guid,
            link_name: self.link_name.clone(),
            short_name: self.short_name.clone(),
            unlocked: self.unlocked(player, previous_completed),
            unknown6: 0,
            name_id: self.name_id,
            description_id: self.description_id,
            icon_id: self.stage_icon_id,
            parent_stage_instance_guid: 0,
            members_only: self.members_only,
            unknown12: 0,
            background_swf: "".to_string(),
            min_players: self.min_players,
            max_players: self.max_players,
            stage_number,
            required_item_id: 0,
            unknown18: 0,
            completed: self.has_completed(player),
            stage_group_instance_guid: 0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub enum MinigameStageGroupChild {
    StageGroup(Arc<MinigameStageGroupConfig>),
    Stage(MinigameCampaignStageConfig),
}

const fn default_true() -> bool {
    true
}

const fn default_matchmaking_timeout_millis() -> u32 {
    10000
}

fn default_score_to_battle_class_xp_expression() -> String {
    "x / 100".to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinigameStageGroupConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub comment: IgnoredAny,
    pub guid: i32,
    pub name_id: u32,
    pub description_id: u32,
    pub icon_id: u32,
    pub stage_icon_id: u32,
    pub stage_select_map_name: String,
    pub required_item_guid: Option<u32>,
    pub members_only: bool,
    #[serde(default = "default_true")]
    pub require_previous_completed: bool,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub default_stage_instance: i32,
    pub stages: Vec<MinigameStageGroupChild>,
}

impl MinigameStageGroupConfig {
    pub fn has_completed_any(&self, player: &Player) -> bool {
        self.stages
            .iter()
            .any(|child: &MinigameStageGroupChild| match child {
                MinigameStageGroupChild::StageGroup(stage_group) => {
                    stage_group.has_completed_any(player)
                }
                MinigameStageGroupChild::Stage(stage) => stage.has_completed(player),
            })
    }

    pub fn unlocked(&self, player: &Player, previous_completed: bool) -> bool {
        if !self.enabled { return false; }
        if let Some(force) = player.minigame_stats.unlock_override(self.guid) {
            return force;
        }

        self.required_item_guid
            .map(|item_guid| player.inventory.contains(&item_guid))
            .unwrap_or(true)
            && (previous_completed || !self.require_previous_completed)
            && (!self.members_only || player.member)
    }

    pub fn to_stage_group_definition(
        &self,
        portal_entry_guid: u32,
    ) -> (
        Vec<MinigameStageGroupDefinition>,
        Vec<MinigameStageDefinition>,
    ) {
        let mut stage_groups = Vec::new();
        let mut stages = Vec::new();
        let mut group_links = Vec::new();

        for (index, child) in self.stages.iter().enumerate() {
            let stage_number = index as u32 + 1;
            match child {
                MinigameStageGroupChild::StageGroup(stage_group) => {
                    let (mut stage_group_definitions, mut stage_definitions) =
                        stage_group.to_stage_group_definition(portal_entry_guid);
                    stage_groups.append(&mut stage_group_definitions);
                    stages.append(&mut stage_definitions);

                    group_links.push(MinigameStageGroupLink {
                        link_id: 0,
                        parent_stage_group_definition_guid: self.guid,
                        parent_stage_definition_guid: 0,
                        child_stage_definition_guid: 0,
                        icon_id: 0,
                        link_name: GROUP_LINK_NAME.to_string(),
                        short_name: stage_group.short_name.clone(),
                        stage_number,
                        child_stage_group_definition_guid: stage_group.guid,
                    });
                }
                MinigameStageGroupChild::Stage(stage) => {
                    stages.push(stage.to_stage_definition(portal_entry_guid));
                    group_links.push(MinigameStageGroupLink {
                        link_id: 0,
                        parent_stage_group_definition_guid: self.guid,
                        parent_stage_definition_guid: 0,
                        child_stage_definition_guid: stage.guid,
                        icon_id: 0,
                        link_name: stage.link_name.clone(),
                        short_name: stage.short_name.clone(),
                        stage_number,
                        child_stage_group_definition_guid: 0,
                    });

                    stage.challenges.iter().for_each(|challenge| {
                        stages.push(challenge.to_stage_definition(portal_entry_guid, stage));
                        group_links.push(MinigameStageGroupLink {
                            link_id: 0,
                            parent_stage_group_definition_guid: self.guid,
                            parent_stage_definition_guid: 0,
                            child_stage_definition_guid: challenge.guid,
                            icon_id: 0,
                            link_name: CHALLENGE_LINK_NAME.to_string(),
                            short_name: "".to_string(),
                            stage_number,
                            child_stage_group_definition_guid: 0,
                        });
                    });
                }
            }
        }

        stage_groups.push(MinigameStageGroupDefinition {
            guid: self.guid,
            portal_entry_guid,
            name_id: self.name_id,
            description_id: self.description_id,
            icon_id: self.icon_id,
            stage_select_map_name: self.stage_select_map_name.clone(),
            stage_progression: "".to_string(),
            show_start_screen_on_play_next: false,
            settings_icon_id: 0,
            opened_from_portal_entry_guid: portal_entry_guid,
            required_item_id: 0,
            required_bundle_id: 0,
            required_prereq_item_id: 0,
            group_links,
        });

        (stage_groups, stages)
    }

    pub fn to_stage_group_instance(
        &self,
        portal_entry_guid: u32,
        player: &Player,
    ) -> CreateMinigameStageGroupInstance {
        let mut stage_instances = Vec::new();
        let mut previous_completed = true;

        for (index, child) in self.stages.iter().enumerate() {
            let stage_number = index as u32 + 1;
            match child {
                MinigameStageGroupChild::StageGroup(stage_group) => {
                    let unlocked = stage_group.unlocked(player, previous_completed);
                    previous_completed = stage_group.has_completed_any(player);

                    stage_instances.push(MinigameStageInstance {
                        stage_instance_guid: 0,
                        portal_entry_guid,
                        link_name: GROUP_LINK_NAME.to_string(),
                        short_name: stage_group.short_name.clone(),
                        unlocked,
                        unknown6: 0,
                        name_id: stage_group.name_id,
                        description_id: stage_group.description_id,
                        icon_id: stage_group.stage_icon_id,
                        parent_stage_instance_guid: 0,
                        members_only: stage_group.members_only,
                        unknown12: 0,
                        background_swf: "".to_string(),
                        min_players: 0,
                        max_players: 0,
                        stage_number,
                        required_item_id: 0,
                        unknown18: 0,
                        completed: previous_completed,
                        stage_group_instance_guid: stage_group.guid,
                    });
                }
                MinigameStageGroupChild::Stage(stage) => {
                    let stage_instance = stage.to_stage_instance(
                        portal_entry_guid,
                        stage_number,
                        player,
                        previous_completed,
                    );
                    previous_completed = stage_instance.completed;

                    for challenge in &stage.challenges {
                        stage_instances.push(challenge.to_stage_instance(
                            portal_entry_guid,
                            player,
                            &stage_instance,
                        ));
                    }
                    stage_instances.push(stage_instance);
                }
            }
        }

        CreateMinigameStageGroupInstance {
            header: MinigameHeader {
                stage_guid: -1,
                sub_op_code: -1,
                stage_group_guid: self.guid,
            },
            stage_group_guid: self.guid,
            name_id: self.name_id,
            description_id: self.description_id,
            icon_id: self.icon_id,
            stage_select_map_name: self.stage_select_map_name.clone(),
            default_stage_instance_guid: self.default_stage_instance,
            stage_instances,
            stage_progression: "".to_string(),
            show_start_screen_on_play_next: false,
            settings_icon_id: 0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinigamePortalEntryConfig {
    #[serde(default)]
    pub comment: IgnoredAny,
    pub guid: u32,
    pub name_id: u32,
    pub description_id: u32,
    pub members_only: bool,
    pub is_flash: bool,
    pub is_active: bool,
    pub param1: u32,
    pub icon_id: u32,
    pub background_icon_id: u32,
    pub is_popular: bool,
    pub is_game_of_day: bool,
    pub sort_order: u32,
    pub tutorial_swf: String,

    #[serde(default)]
    pub daily_type: Option<String>,
    pub stage_group: Arc<MinigameStageGroupConfig>,
}

impl MinigamePortalEntryConfig {
    pub fn to_portal_entry(
        &self,
        portal_category_guid: u32,
    ) -> (
        MinigamePortalEntry,
        Vec<MinigameStageGroupDefinition>,
        Vec<MinigameStageDefinition>,
    ) {
        let mut stage_groups = Vec::new();
        let mut stages = Vec::new();

        let (mut stage_group_definitions, mut stage_definitions) =
            self.stage_group.to_stage_group_definition(self.guid);
        stage_groups.append(&mut stage_group_definitions);
        stages.append(&mut stage_definitions);

        (
            MinigamePortalEntry {
                guid: self.guid,
                name_id: self.name_id,
                description_id: self.description_id,
                members_only: self.members_only,
                is_flash: self.is_flash,
                is_micro: false,
                is_active: self.is_active,
                param1: self.param1,
                icon_id: self.icon_id,
                background_icon_id: self.background_icon_id,
                is_popular: self.is_popular,
                is_game_of_day: self.is_game_of_day,
                portal_category_guid,
                sort_order: self.sort_order,
                tutorial_swf: self.tutorial_swf.clone(),
            },
            stage_groups,
            stages,
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinigamePortalCategoryConfig {
    #[serde(default)]
    pub comment: IgnoredAny,
    pub guid: u32,
    pub name_id: u32,
    pub icon_id: u32,
    pub sort_order: u32,
    pub portal_entries: Vec<MinigamePortalEntryConfig>,
}

#[derive(Deserialize)]
pub struct MinigamesYamlRoot {
    #[serde(default)]
    pub daily_reset_utc_offset_seconds: i32,
    pub categories: Vec<MinigamePortalCategoryConfig>,
}

impl From<&MinigamePortalCategoryConfig>
    for (
        MinigamePortalCategory,
        Vec<MinigamePortalEntry>,
        Vec<MinigameStageGroupDefinition>,
        Vec<MinigameStageDefinition>,
    )
{
    fn from(value: &MinigamePortalCategoryConfig) -> Self {
        let mut entries = Vec::new();
        let mut stage_groups = Vec::new();
        let mut stages = Vec::new();

        for entry in &value.portal_entries {
            let (entry_definition, mut stage_group_definitions, mut stage_definitions) =
                entry.to_portal_entry(value.guid);
            entries.push(entry_definition);
            stage_groups.append(&mut stage_group_definitions);
            stages.append(&mut stage_definitions);
        }

        (
            MinigamePortalCategory {
                guid: value.guid,
                name_id: value.name_id,
                icon_id: value.icon_id,
                sort_order: value.sort_order,
            },
            entries,
            stage_groups,
            stages,
        )
    }
}

impl From<&[MinigamePortalCategoryConfig]> for MinigameDefinitions {
    fn from(value: &[MinigamePortalCategoryConfig]) -> Self {
        let mut portal_categories = Vec::new();
        let mut portal_entries = Vec::new();
        let mut stage_groups = Vec::new();
        let mut stages = Vec::new();

        for category in value {
            let (
                category_definition,
                mut entry_definitions,
                mut stage_group_definitions,
                mut stage_definitions,
            ) = category.into();
            portal_categories.push(category_definition);
            portal_entries.append(&mut entry_definitions);
            stage_groups.append(&mut stage_group_definitions);
            stages.append(&mut stage_definitions);
        }

        MinigameDefinitions {
            header: MinigameHeader {
                stage_guid: -1,
                sub_op_code: -1,
                stage_group_guid: -1,
            },
            stages,
            stage_groups,
            portal_entries,
            portal_categories,
        }
    }
}

pub enum MinigameStageConfig<'a> {
    CampaignStage(&'a MinigameCampaignStageConfig),
    Challenge(&'a MinigameChallengeConfig, &'a MinigameCampaignStageConfig),
}

impl MinigameStageConfig<'_> {
    pub fn guid(&self) -> i32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.guid,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.guid,
        }
    }

    pub fn max_players(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.max_players,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.max_players,
        }
    }

    pub fn min_players(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.min_players,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.min_players,
        }
    }

    pub fn zone_template_guid(&self) -> u8 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.zone_template_guid,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.zone_template_guid,
        }
    }

    pub fn minigame_type(&self) -> &MinigameType {
        match self {
            MinigameStageConfig::CampaignStage(stage) => &stage.minigame_type,
            MinigameStageConfig::Challenge(challenge, ..) => &challenge.minigame_type,
        }
    }

    pub fn matchmaking_timeout_millis(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.matchmaking_timeout_millis,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.matchmaking_timeout_millis,
        }
    }

    pub fn single_player_stage_guid(&self) -> Option<StageLocator> {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.single_player_stage_guid,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.single_player_stage_guid,
        }
    }

    pub fn score_to_credits_expression(&self) -> &String {
        match self {
            MinigameStageConfig::CampaignStage(stage) => &stage.score_to_credits_expression,
            MinigameStageConfig::Challenge(challenge, ..) => &challenge.score_to_credits_expression,
        }
    }

    pub fn score_to_battle_class_xp_expression(&self) -> &String {
        match self {
            MinigameStageConfig::CampaignStage(stage) => &stage.score_to_battle_class_xp_expression,
            MinigameStageConfig::Challenge(challenge, ..) => {
                &challenge.score_to_battle_class_xp_expression
            }
        }
    }

    pub fn name_id(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.name_id,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.name_id,
        }
    }

    pub fn description_id(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.description_id,
            MinigameStageConfig::Challenge(challenge, ..) => challenge.description_id,
        }
    }

    pub fn start_screen_icon_id(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.start_screen_icon_id,
            MinigameStageConfig::Challenge(_, base_stage) => base_stage.start_screen_icon_id,
        }
    }

    pub fn difficulty(&self) -> u32 {
        match self {
            MinigameStageConfig::CampaignStage(stage) => stage.difficulty,
            MinigameStageConfig::Challenge(_, base_stage) => base_stage.difficulty,
        }
    }
}

pub struct StageConfigRef<'a> {
    pub stage_config: MinigameStageConfig<'a>,
    pub stage_number: u32,
    pub stage_group_guid: i32,
    pub portal_entry_guid: u32,
}

pub struct AllMinigameConfigs {
    categories: Vec<MinigamePortalCategoryConfig>,
    stage_groups: BTreeMap<i32, (Arc<MinigameStageGroupConfig>, u32)>,
}

impl AllMinigameConfigs {
    pub fn definitions(&self) -> MinigameDefinitions {
        (&self.categories[..]).into()
    }

    pub fn stage_group_instance(
        &self,
        stage_group_guid: i32,
        player: &Player,
    ) -> Result<CreateMinigameStageGroupInstance, ProcessPacketError> {
        let Some((stage_group, portal_entry_guid)) = self.stage_groups.get(&stage_group_guid)
        else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Requested unknown stage group instance {}",
                    stage_group_guid
                ),
            ));
        };

        Ok(stage_group.to_stage_group_instance(*portal_entry_guid, player))
    }

    pub fn stage_configs(&self) -> impl Iterator<Item = StageConfigRef> {
        self.stage_groups
            .values()
            .flat_map(|(stage_group, portal_entry_guid)| {
                stage_group
                    .stages
                    .iter()
                    .enumerate()
                    .filter_map(|(index, child)| match child {
                        MinigameStageGroupChild::StageGroup(_) => None,
                        MinigameStageGroupChild::Stage(stage) => Some((index, stage)),
                    })
                    .flat_map(move |(index, stage)| {
                        let stage_number = index as u32 + 1;
                        iter::once(StageConfigRef {
                            stage_config: MinigameStageConfig::CampaignStage(stage),
                            stage_number,
                            stage_group_guid: stage_group.guid,
                            portal_entry_guid: *portal_entry_guid,
                        })
                        .chain(stage.challenges.iter().map(
                            move |challenge| StageConfigRef {
                                stage_config: MinigameStageConfig::Challenge(challenge, stage),
                                stage_number,
                                stage_group_guid: stage_group.guid,
                                portal_entry_guid: *portal_entry_guid,
                            },
                        ))
                    })
            })
    }

    pub fn stage_config(&self, stage_group_guid: i32, stage_guid: i32) -> Option<StageConfigRef> {
        self.stage_groups
            .get(&stage_group_guid)
            .and_then(|(stage_group, portal_entry_guid)| {
                stage_group
                    .stages
                    .iter()
                    .enumerate()
                    .find_map(|(index, child)| {
                        let MinigameStageGroupChild::Stage(stage) = child else {
                            return None;
                        };

                        let stage_number = index as u32 + 1;
                        if stage.guid == stage_guid {
                            return Some(StageConfigRef {
                                stage_config: MinigameStageConfig::CampaignStage(stage),
                                stage_number,
                                stage_group_guid: stage_group.guid,
                                portal_entry_guid: *portal_entry_guid,
                            });
                        }

                        for challenge in &stage.challenges {
                            if challenge.guid == stage_guid {
                                return Some(StageConfigRef {
                                    stage_config: MinigameStageConfig::Challenge(challenge, stage),
                                    stage_number,
                                    stage_group_guid: stage_group.guid,
                                    portal_entry_guid: *portal_entry_guid,
                                });
                            }
                        }

                        None
                    })
            })
    }

    pub fn stage_unlocked(&self, stage_group_guid: i32, stage_guid: i32, player: &Player) -> bool {
        if let Some((root_stage_group, _)) = self.stage_groups.get(&stage_group_guid) {
            let mut previous_completed = true;

            for child in root_stage_group.stages.iter() {
                match child {
                    MinigameStageGroupChild::StageGroup(stage_group) => {
                        previous_completed = stage_group.has_completed_any(player);
                    }
                    MinigameStageGroupChild::Stage(stage) => {
                        let unlocked = stage.unlocked(player, previous_completed);
                        previous_completed = stage.has_completed(player);

                        if stage_guid == stage.guid {
                            return unlocked;
                        }

                        for challenge in &stage.challenges {
                            if stage_guid == challenge.guid {
                                return challenge.unlocked(player, previous_completed);
                            }
                        }
                    }
                }
            }
        }

        false
    }
}

fn insert_stage_groups(
    portal_entry_guid: u32,
    stage_group: &Arc<MinigameStageGroupConfig>,
    map: &mut BTreeMap<i32, (Arc<MinigameStageGroupConfig>, u32)>,
) {
    map.insert(stage_group.guid, (stage_group.clone(), portal_entry_guid));

    for child in &stage_group.stages {
        if let MinigameStageGroupChild::StageGroup(stage_group) = child {
            insert_stage_groups(portal_entry_guid, stage_group, map);
        }
    }
}

impl From<Vec<MinigamePortalCategoryConfig>> for AllMinigameConfigs {
    fn from(value: Vec<MinigamePortalCategoryConfig>) -> Self {
        let mut stage_groups = BTreeMap::new();
        for category in &value {
            for entry in &category.portal_entries {
                insert_stage_groups(entry.guid, &entry.stage_group, &mut stage_groups);
            }
        }

        AllMinigameConfigs {
            categories: value,
            stage_groups,
        }
    }
}

pub fn load_all_minigames(config_dir: &Path) -> Result<AllMinigameConfigs, ConfigError> {
    let minigames_path = config_dir.join("minigames.yaml");
    debug!("Loading minigames from: {:?}", minigames_path);

    let mut file = File::open(&minigames_path)?;

    let mut configs: Vec<MinigamePortalCategoryConfig> = {
        let mut contents = String::new();
        file.read_to_string(&mut contents)?;

        match serde_yaml::from_str::<MinigamesYamlRoot>(&contents) {
            Ok(root) => {
                if root.daily_reset_utc_offset_seconds != -28_800 {
                    return Err(ConfigError::ConstraintViolated(
                        "Daily Games API and game must both use fixed UTC-08:00".into()));
                }
                debug!(
                    "Successfully parsed minigames.yaml in new format (with {} categories)",
                    root.categories.len()
                );
                root.categories
            }
            Err(new_format_err) => {
                debug!(
                    "New format parsing failed: {}, trying old format...",
                    new_format_err
                );

                serde_yaml::from_str::<Vec<MinigamePortalCategoryConfig>>(&contents)?
            }
        }
    };

    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() != Ok("1") {
        for category in &mut configs { category.portal_entries.retain(|entry| entry.guid != 17); }
    }
    let mut portal_category_guids = BTreeSet::new();
    let mut portal_entry_guids = BTreeSet::new();
    let mut stage_group_guids = BTreeSet::new();
    let mut stage_guids = BTreeSet::new();

    for portal_category in configs.iter() {
        if !portal_category_guids.insert(portal_category.guid) {
            return Err(ConfigError::ConstraintViolated(format!(
                "Two portal categories have GUID {}",
                portal_category.guid
            )));
        }

        for potral_entry in portal_category.portal_entries.iter() {
            if !portal_entry_guids.insert(potral_entry.guid) {
                return Err(ConfigError::ConstraintViolated(format!(
                    "Two portal entries have GUID {}",
                    potral_entry.guid
                )));
            }

            if !stage_group_guids.insert(potral_entry.stage_group.guid) {
                return Err(ConfigError::ConstraintViolated(format!(
                    "Two stage groups have GUID {}",
                    potral_entry.stage_group.guid
                )));
            }

            for child in potral_entry.stage_group.stages.iter() {
                match child {
                    MinigameStageGroupChild::StageGroup(stage_group) => {
                        if !stage_group_guids.insert(stage_group.guid) {
                            return Err(ConfigError::ConstraintViolated(format!(
                                "Two stage groups have GUID {}",
                                stage_group.guid
                            )));
                        }
                    }
                    MinigameStageGroupChild::Stage(stage) => {
                        if !stage_guids.insert(stage.guid) {
                            return Err(ConfigError::ConstraintViolated(format!(
                                "Two stages have GUID {}",
                                stage.guid
                            )));
                        }
                    }
                }
            }
        }
    }

    let configs: AllMinigameConfigs = configs.into();
    for stage in configs.stage_configs() {
        if let MinigameType::Flash { game_type, .. } = stage.stage_config.minigame_type() {
            super::daily::validate(game_type).map_err(ConfigError::ConstraintViolated)?;
        }
    }
    Ok(configs)
}

pub fn process_minigame_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code: u8 = cursor.read_u8()?;
    match MinigameOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            MinigameOpCode::RequestTCGLaunchTicket => {
                let _header=MinigameHeader::deserialize(cursor)?;
                if cursor.position() as usize != cursor.get_ref().len() {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated,"Trailing Card Assault launch bytes".into()));
                }
                handle_card_assault_ticket(sender,game_server)
            }
            MinigameOpCode::RequestMinigameStageGroupInstance => {
                let request = RequestMinigameStageGroupInstance::deserialize(cursor)?;
                handle_request_stage_group_instance(request, sender, game_server)
            }
            MinigameOpCode::RequestCreateActiveMinigame => {
                let request = RequestCreateActiveMinigame::deserialize(cursor)?;
                handle_request_create_active_minigame(request, sender, game_server)
            }
            MinigameOpCode::RequestStartActiveMinigame => {
                let request = RequestStartActiveMinigame::deserialize(cursor)?;
                handle_request_start_active_minigame(request, sender, game_server)
            }
            MinigameOpCode::RequestCancelActiveMinigame => {
                RequestCancelActiveMinigame::deserialize(cursor)?;
                handle_request_cancel_active_minigame(true, sender, game_server)
            }
            MinigameOpCode::PauseActiveMinigame => {
                let _header = MinigameHeader::deserialize(cursor)?;
                Ok(Vec::new())
            }
            MinigameOpCode::ResumeActiveMinigame => {
                let _header = MinigameHeader::deserialize(cursor)?;
                Ok(Vec::new())
            }
            MinigameOpCode::UnknownClientPacket => Ok(Vec::new()),
            MinigameOpCode::FlashPayload => {
                let payload = FlashPayload::deserialize(cursor)?;
                handle_flash_payload(payload, sender, game_server)
            }
            MinigameOpCode::SaberStrike => process_saber_strike_packet(cursor, sender, game_server),
            MinigameOpCode::SaberDuel => process_saber_duel_packet(cursor, sender, game_server),
            _ => {
                let mut buffer = Vec::new();
                cursor.read_to_end(&mut buffer)?;
                Err(ProcessPacketError::new(
                    ProcessPacketErrorType::UnknownOpCode,
                    format!(
                        "Unimplemented minigame op code: {:?} {:x?}",
                        op_code, buffer
                    ),
                ))
            }
        },
        Err(_) => {
            let mut buffer = Vec::new();
            cursor.read_to_end(&mut buffer)?;
            Err(ProcessPacketError::new(
                ProcessPacketErrorType::UnknownOpCode,
                format!("Unknown minigame packet: {}, {:x?}", raw_op_code, buffer),
            ))
        }
    }
}

fn handle_card_assault_ticket(sender:u32,game_server:&GameServer)->Result<Vec<Broadcast>,ProcessPacketError> {
    let reject=|message:String|ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated,message);
    let guid=player_guid(sender);
    let stage=crate::card_assault::bridge::selected_stage(game_server,guid).map_err(|e|reject(e.to_string()))?;
    let credentials=crate::card_assault::bridge::issue_ticket(game_server,guid,stage).map_err(|e|reject(e.to_string()))?;
    info!("Card Assault external launch authorized for player {} stage {}",sender,stage);
    Ok(vec![Broadcast::Single(sender,vec![

        GamePacket::serialize(&TunneledPacket {unknown1:true,
            inner:crate::game_server::packets::login::UpdateClientSessionData {
                session_id:credentials.session_id,station_name:String::new(),
                session_metadata:String::new(),realm:String::new(),
            }}),
        GamePacket::serialize(&TunneledPacket {unknown1:true,
            inner:crate::game_server::packets::minigame::TradingCardStartGame {
                header:MinigameHeader {stage_guid:stage,sub_op_code:-1,stage_group_guid:0},
                launch_ticket:credentials.ticket,
            }}),
    ])])
}

fn handle_request_stage_group_instance(
    request: RequestMinigameStageGroupInstance,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    show_stage_group_instance(request.header.stage_group_guid, sender, game_server)
}

pub fn show_stage_group_instance(
    stage_group_guid: i32,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![player_guid(sender)],
            write_guids: Vec::new(),
            character_consumer: move |_, characters_read, _, _| {
                let Some(character_read_handle) = characters_read.get(&player_guid(sender)) else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Unknown character {} requested a stage group instance {}",
                            sender, stage_group_guid
                        ),
                    ));
                };

                let CharacterType::Player(player) = &character_read_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Non-player character {} requested a stage group instance {}",
                            sender, stage_group_guid
                        ),
                    ));
                };

                Ok(vec![Broadcast::Single(
                    sender,
                    vec![
                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: game_server
                                .minigames()
                                .stage_group_instance(stage_group_guid, player)?,
                        }),
                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: ShowStageInstanceSelect {
                                header: MinigameHeader {
                                    stage_guid: -1,
                                    sub_op_code: -1,
                                    stage_group_guid,
                                },
                            },
                        }),
                    ],
                )])
            },
        })
}

fn find_matchmaking_group(
    characters_table_write_handle: &CharacterTableWriteHandle<'_>,
    minigame_data_table_write_handle: &MinigameDataTableWriteHandle<'_>,
    required_space: u32,
    max_players: u32,
    stage_guid: i32,
    start_time: Instant,
) -> Option<(MinigameMatchmakingGroup, u32)> {
    let range = (MatchmakingGroupStatus::Open, stage_guid, start_time)
        ..=(MatchmakingGroupStatus::Open, stage_guid, Instant::now());

    let mut group_to_join = None;
    for matchmaking_group in minigame_data_table_write_handle.keys_by_index2_range(range) {
        let players_in_group = characters_table_write_handle
            .keys_by_index4(&matchmaking_group)
            .count() as u32;
        if players_in_group <= max_players.saturating_sub(required_space) {
            group_to_join = Some((
                matchmaking_group,
                max_players.saturating_sub(players_in_group),
            ));
        }
    }

    group_to_join
}

fn set_initial_minigame_status(
    sender: u32,
    group: MinigameMatchmakingGroup,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    stage_config: &StageConfigRef,
) -> Result<(), ProcessPacketError> {
    characters_table_write_handle.update_value_indices(
        player_guid(sender),
        |possible_character_write_handle, _| {
            let Some(character_write_handle) = possible_character_write_handle else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Character {} requested to join a stage {} but does not exist",
                        player_guid(sender),
                        stage_config.stage_config.guid()
                    ),
                ));
            };

            let CharacterType::Player(ref mut player) =
                &mut character_write_handle.stats.character_type
            else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Character {} requested to join a stage {} but is not a player",
                        player_guid(sender),
                        stage_config.stage_config.guid()
                    ),
                ));
            };

            player.minigame_status = Some(MinigameStatus {
                group,
                teleported_to_game: false,
                game_created: false,
                game_won: false,
                score_entries: Vec::new(),
                total_score: 0,
                awarded_credits: 0,
                type_data: MinigameTypeData::Empty,
            });

            Ok(())
        },
    )
}

fn handle_request_create_active_minigame(
    request: RequestCreateActiveMinigame,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let Some(stage_config) = game_server
        .minigames()
        .stage_config(request.header.stage_group_guid, request.header.stage_guid)
    else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} requested to join stage {} in stage group {}, but it doesn't exist",
                sender, request.header.stage_guid, request.header.stage_group_guid
            ),
        ));
    };

    let now = Instant::now();
    game_server.lock_enforcer().write_characters(
        |characters_table_write_handle, minigame_data_lock_enforcer| {
            minigame_data_lock_enforcer.write_minigame_data(
                |minigame_data_table_write_handle, zones_lock_enforcer| {
                    zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                        let mut broadcasts = Vec::new();

                        let required_space = 1;
                        let (open_group, space_left) = find_matchmaking_group(
                            characters_table_write_handle,
                            minigame_data_table_write_handle,
                            required_space,
                            stage_config.stage_config.max_players(),
                            stage_config.stage_config.guid(),
                            game_server.start_time(),
                        )
                        .unwrap_or_else(|| {
                            let new_group = MinigameMatchmakingGroup {
                                stage_group_guid: stage_config.stage_group_guid,
                                stage_guid: stage_config.stage_config.guid(),
                                creation_time: now,
                                owner_guid: sender,
                            };

                            (new_group, stage_config.stage_config.max_players())
                        });

                        set_initial_minigame_status(
                            sender,
                            open_group,
                            characters_table_write_handle,
                            &stage_config,
                        )?;

                        let mut players_in_group: Vec<u32> = characters_table_write_handle
                            .keys_by_index4(&open_group)
                            .filter_map(|guid| shorten_player_guid(guid).ok())
                            .collect();
                        players_in_group.shuffle(&mut thread_rng());

                        if minigame_data_table_write_handle.get(open_group).is_none() {
                            debug!(" Creating SharedMinigameData placeholder (waiting for all players)");
                            minigame_data_table_write_handle.insert(SharedMinigameData {
                                guid: open_group,
                                readiness: MinigameReadiness::Matchmaking,
                                data: SharedMinigameTypeData::None,
                            });
                        }

                        if space_left <= required_space {
                            broadcasts.append(&mut prepare_active_minigame_instance(
                                open_group,
                                &players_in_group,
                                &stage_config,
                                characters_table_write_handle,
                                minigame_data_table_write_handle,
                                zones_table_write_handle,
                                None,
                                game_server,
                            ));
                        } else {
                            broadcasts.push(Broadcast::Single(
                                sender,
                                vec![GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: SendStringId {
                                        sender_guid: player_guid(sender),
                                        message_id: 19149,
                                        is_anonymous: true,
                                        unknown2: false,
                                        is_action_bar_message: true,
                                        action_bar_text_color: ActionBarTextColor::Yellow,
                                        target_guid: 0,
                                        owner_guid: 0,
                                        unknown7: 0,
                                    },
                                })],
                            ));
                        }

                        Ok(broadcasts)
                    })
                },
            )
        },
    )
}

pub fn prepare_active_minigame_instance(
    matchmaking_group: MinigameMatchmakingGroup,
    members: &[u32],
    stage_config: &StageConfigRef,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    minigame_data_table_write_handle: &mut MinigameDataTableWriteHandle<'_>,
    zones_table_write_handle: &mut ZoneTableWriteHandle<'_>,
    message_id: Option<u32>,
    game_server: &GameServer,
) -> Vec<Broadcast> {
    let stage_group_guid = stage_config.stage_group_guid;
    let stage_guid = stage_config.stage_config.guid();

    let mut broadcasts = Vec::new();

    let zone_template_guid = stage_config.stage_config.zone_template_guid();
    let start_pos = game_server
        .read_zone_templates()
        .get(&zone_template_guid)
        .map(|template| template.default_spawn_pos);

    debug!(
        " Updating SharedMinigameData with {} members: {:?}",
        members.len(),
        members
    );
    if let Some(shared_minigame_data) = minigame_data_table_write_handle.get(matchmaking_group) {
        let mut minigame_data_write = shared_minigame_data.write();
        minigame_data_write.data = SharedMinigameTypeData::from(
            stage_config.stage_config.minigame_type(),
            members,
            matchmaking_group,
            stage_config.stage_config.difficulty(),
            start_pos,
        );
        minigame_data_write.readiness = MinigameReadiness::InitialPlayersLoading(
            BTreeSet::from_iter(members.iter().copied()),
            Vec::new(),
        );
        drop(minigame_data_write);
    }

    let teleport_result: Result<(Vec<Broadcast>, Vec<Vec<u8>>), ProcessPacketError> = (|| {
        let new_instance_guid = game_server.get_or_create_instance(
            characters_table_write_handle,
            zones_table_write_handle,
            stage_config.stage_config.zone_template_guid(),
            stage_config.stage_config.max_players(),
        )?;

        let mut ai_add_packets = Vec::new();
        if let Some(shared_minigame_data) = minigame_data_table_write_handle.get(matchmaking_group)
        {
            let minigame_data_read = shared_minigame_data.read();
            let characters = minigame_data_read.characters(new_instance_guid, game_server)?;
            drop(minigame_data_read);

            debug!(" Spawning {} AI character(s) for minigame (is_ai_match will be false for multiplayer)", characters.len());
            for character in characters {
                debug!(
                    "    AI Character GUID: {}, Position: ({}, {}, {}), Instance: {}",
                    character.stats.guid(),
                    character.stats.pos.x,
                    character.stats.pos.y,
                    character.stats.pos.z,
                    character.stats.instance_guid
                );

                let add_packets = character.stats.add_packets(
                    false,
                    game_server.mounts(),
                    game_server.items(),
                    game_server.customizations(),
                );
                debug!(
                    "    Generated {} add packets for AI character",
                    add_packets.len()
                );
                ai_add_packets.extend(add_packets);

                characters_table_write_handle.insert(character);
            }
        } else {
            debug!(
                " No shared minigame data found for matchmaking group {:?}",
                matchmaking_group
            );
        }

        let default_saber_guids = minigame_data_table_write_handle
            .get(matchmaking_group)
            .and_then(|data| data.read().data.default_saber_guids());

        let mut teleport_broadcasts = Vec::new();
        for member_guid in members {
            let Some(character) = characters_table_write_handle.get(player_guid(*member_guid))
            else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Unknown player {} tried to create an active minigame",
                        member_guid
                    ),
                ));
            };

            let mut character_write_handle = character.write();

            let mut needs_wield_type_update = false;
            let mut player_battle_class = 0u32;

            {
                let CharacterType::Player(player) =
                    &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to create an active minigame, but their character isn't a player", member_guid)));
                };

                if !game_server
                    .minigames()
                    .stage_unlocked(stage_group_guid, stage_guid, player)
                {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to create an active minigame for a stage {} they haven't unlocked", member_guid, stage_guid)));
                }

                if let Some((hilt, shape, color)) = default_saber_guids {
                    if !player.has_saber_equipped(game_server) {
                        debug!(
                            " Player {} doesn't have a saber - equipping defaults for minigame",
                            member_guid
                        );
                        player.equip_default_sabers(hilt, shape, color);
                        needs_wield_type_update = true;
                        player_battle_class = player.active_battle_class;
                    }
                }

                let Some(minigame_status) = &mut player.minigame_status else {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to create an active minigame, but their minigame status is not set", member_guid)));
                };

                if super::daily::is_daily(stage_config.stage_config.minigame_type()) {
                    let history = super::daily::load_status(*member_guid, game_server)?;
                    if history.played(stage_guid, history.reset_day) {
                        return Err(super::daily::error("This daily game has already been played today"));
                    }
                }
                minigame_status.type_data = MinigameTypeData::from_minigame_type(
                    stage_config.stage_config.minigame_type(), *member_guid, minigame_status.group,
                );
            }

            if needs_wield_type_update {
                use crate::game_server::packets::item::WieldType;
                let new_wield_type = WieldType::SingleSaber;
                character_write_handle.stats.set_wield_type(new_wield_type);
                debug!(
                    " Updated player {} wield_type to {:?}",
                    member_guid, new_wield_type
                );

                if let Some((hilt, shape, color)) = default_saber_guids {
                    let mut equip_packets = Vec::new();

                    let slots_to_clear = [
                        EquipmentSlot::PrimaryWeapon,
                        EquipmentSlot::SecondaryWeapon,
                        EquipmentSlot::PrimarySaberShape,
                        EquipmentSlot::PrimarySaberColor,
                        EquipmentSlot::SecondarySaberShape,
                        EquipmentSlot::SecondarySaberColor,
                    ];
                    for slot in slots_to_clear {
                        equip_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: UnequipItem {
                                slot,
                                battle_class: player_battle_class,
                            },
                        }));
                    }

                    if let Some(hilt_item) = game_server.items().get(&hilt) {
                        let item_class = game_server
                            .item_classes()
                            .definitions
                            .get(&hilt_item.item_class)
                            .map(|ic| ic.guid as i32)
                            .unwrap_or(0);
                        equip_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: EquipItem {
                                item_guid: hilt,
                                attachment: Attachment {
                                    model_name: hilt_item.model_name.clone(),
                                    texture_alias: hilt_item.texture_alias.clone(),
                                    tint_alias: hilt_item.tint_alias.clone(),
                                    tint: hilt_item.tint,
                                    composite_effect: hilt_item.composite_effect,
                                    slot: EquipmentSlot::PrimaryWeapon,
                                },
                                battle_class: player_battle_class,
                                item_class,
                                equip: true,
                            },
                        }));
                    }

                    if let Some(shape_item) = game_server.items().get(&shape) {
                        let item_class = game_server
                            .item_classes()
                            .definitions
                            .get(&shape_item.item_class)
                            .map(|ic| ic.guid as i32)
                            .unwrap_or(0);
                        equip_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: EquipItem {
                                item_guid: shape,
                                attachment: Attachment {
                                    model_name: shape_item.model_name.clone(),
                                    texture_alias: shape_item.texture_alias.clone(),
                                    tint_alias: shape_item.tint_alias.clone(),
                                    tint: shape_item.tint,
                                    composite_effect: shape_item.composite_effect,
                                    slot: EquipmentSlot::PrimarySaberShape,
                                },
                                battle_class: player_battle_class,
                                item_class,
                                equip: true,
                            },
                        }));
                    }

                    if let Some(color_item) = game_server.items().get(&color) {
                        let item_class = game_server
                            .item_classes()
                            .definitions
                            .get(&color_item.item_class)
                            .map(|ic| ic.guid as i32)
                            .unwrap_or(0);
                        equip_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: EquipItem {
                                item_guid: color,
                                attachment: Attachment {
                                    model_name: color_item.model_name.clone(),
                                    texture_alias: color_item.texture_alias.clone(),
                                    tint_alias: color_item.tint_alias.clone(),
                                    tint: color_item.tint,
                                    composite_effect: color_item.composite_effect,
                                    slot: EquipmentSlot::PrimarySaberColor,
                                },
                                battle_class: player_battle_class,
                                item_class,
                                equip: true,
                            },
                        }));
                    }

                    debug!(" Sending {} equipment update packets to player {} to update their own view",
                          equip_packets.len(), member_guid);
                    teleport_broadcasts.push(Broadcast::Single(*member_guid, equip_packets));
                }
            }

            drop(character_write_handle);

            if let Some(message) = message_id {
                teleport_broadcasts.push(Broadcast::Single(
                    *member_guid,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: SendStringId {
                            sender_guid: player_guid(*member_guid),
                            message_id: message,
                            is_anonymous: true,
                            unknown2: false,
                            is_action_bar_message: true,
                            action_bar_text_color: ActionBarTextColor::Yellow,
                            target_guid: 0,
                            owner_guid: 0,
                            unknown7: 0,
                        },
                    })],
                ));
            }

            let result: Result<Vec<Broadcast>, ProcessPacketError> = teleport_to_zone!(
                characters_table_write_handle,
                *member_guid,
                zones_table_write_handle,
                &zones_table_write_handle
                    .get(new_instance_guid)
                    .unwrap_or_else(|| panic!(
                        "Zone instance {} should have been created or already exist but is missing",
                        new_instance_guid
                    ))
                    .read(),
                None,
                None,
                game_server.mounts(),
                game_server,
            );

            teleport_broadcasts.append(&mut result?);

            let Some(character) = characters_table_write_handle.get(player_guid(*member_guid))
            else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Unknown player {} disappeared after being teleported to a minigame",
                        member_guid
                    ),
                ));
            };
            let mut character_write_handle = character.write();
            let CharacterType::Player(player) = &mut character_write_handle.stats.character_type
            else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Player {} became a non-player after teleporting them to a minigame",
                        member_guid
                    ),
                ));
            };

            let Some(minigame_status) = &mut player.minigame_status else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Player {} lost their minigame status after being teleported to a minigame",
                        member_guid
                    ),
                ));
            };
            minigame_status.teleported_to_game = true;
        }

        Ok((teleport_broadcasts, ai_add_packets))
    })();

    match teleport_result {
        Ok((mut teleport_broadcasts, ai_add_packets)) => {
            broadcasts.append(&mut teleport_broadcasts);

            if !ai_add_packets.is_empty() {
                debug!(
                    " Sending {} AI add packets to {} players AFTER teleport",
                    ai_add_packets.len(),
                    members.len()
                );
                broadcasts.push(Broadcast::Multi(members.to_vec(), ai_add_packets));
            }

            minigame_data_table_write_handle.update_value_indices(
                matchmaking_group,
                |possible_minigame_data, _| {
                    let Some(minigame_data) = possible_minigame_data else {
                        debug!(
                            "Unable to find shared minigame data for group {:?}",
                            matchmaking_group
                        );
                        return;
                    };

                    minigame_data.readiness = MinigameReadiness::InitialPlayersLoading(
                        BTreeSet::from_iter(members.iter().copied()),
                        Vec::new(),
                    );
                },
            );
        }
        Err(err) => {
            info!("Couldn't add a player to the minigame, ending the game: {} (stage group {}, stage {})", err, stage_group_guid, stage_guid);
            let leave_result = leave_active_minigame_if_any(
                LeaveMinigameTarget::Group(matchmaking_group),
                characters_table_write_handle,
                minigame_data_table_write_handle,
                zones_table_write_handle,
                message_id,
                false,
                game_server,
            );

            match leave_result {
                Ok((mut leave_broadcasts, save_jobs)) => {
                    broadcasts.append(&mut leave_broadcasts);

                    if !save_jobs.is_empty() {
                        info!("[MINIGAME-SCORE]  {} save jobs from prepare-error leave path are being dropped (write-lock context); SaberDuel score for these forfeits won't persist. Rare path.", save_jobs.len());
                    }
                }
                Err(err) => info!("Unable to remove players after trying to prepare the active minigame for group {:?}: {}", matchmaking_group, err),
            }
        }
    }

    broadcasts
}

fn handle_request_start_active_minigame(
    request: RequestStartActiveMinigame,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: vec![player_guid(sender)],
        write_guids: Vec::new(),
        character_consumer: |_, characters_read, _, minigame_data_lock_enforcer| {
            let Some(character_read_handle) = characters_read.get(&player_guid(sender)) else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unknown player {} requested to start an active minigame", sender)));
            };

            let CharacterType::Player(player) = &character_read_handle.stats.character_type else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} requested to start an active minigame, but their character isn't a player", sender)));
            };

            let Some(minigame_status) = &player.minigame_status else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} requested to start an active minigame (stage {}), but they aren't in an active minigame", sender, request.header.stage_guid)));
            };

            if request.header.stage_guid != minigame_status.group.stage_guid {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} requested to start an active minigame (stage {}), but they're in a different minigame (stage group {}, stage {})", sender, request.header.stage_guid, minigame_status.group.stage_group_guid, minigame_status.group.stage_guid)));
            };

            let mut packets = Vec::new();

            let Some(StageConfigRef {stage_config, ..}) = game_server.minigames().stage_config(minigame_status.group.stage_group_guid, minigame_status.group.stage_guid) else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} requested to start active minigame with stage config {} (stage group {}) that does not exist", sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)));
            };

            minigame_data_lock_enforcer.read_minigame_data(|_| MinigameDataLockRequest {
                read_guids: Vec::new(),
                write_guids: vec![minigame_status.group],
                minigame_data_consumer: |_, _, mut minigame_data_write, _| {
                    let Some(shared_minigame_data) = minigame_data_write.get_mut(&minigame_status.group) else {
                        return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unable to find shared minigame data for group {:?} when starting minigame for player {}", minigame_status.group, sender)));
                    };

                    let mut stage_group_instance =
                    game_server.minigames().stage_group_instance(minigame_status.group.stage_group_guid, player)?;
                    stage_group_instance.header.stage_guid = minigame_status.group.stage_guid;

                    stage_group_instance.default_stage_instance_guid = minigame_status.group.stage_guid;

                    packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: ExecuteScriptWithStringParams {
                            script_name: "UIGlobal.SetStateMain".to_string(),
                            params: vec![],
                        },
                    }));
                    packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: stage_group_instance,
                    }));

                    match stage_config.minigame_type() {
                        MinigameType::Flash { game_swf_name, .. } => {
                            packets.push(
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: StartFlashGame {
                                        loader_script_name: "MiniGameFlash".to_string(),
                                        game_swf_name: game_swf_name.clone(),
                                        is_micro: false,
                                    },
                                })
                            );
                        },
                        MinigameType::SaberStrike { saber_strike_stage_id } => {
                            packets.push(
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: SaberStrikeStageData {
                                        minigame_header: MinigameHeader {
                                            stage_guid: minigame_status.group.stage_guid,
                                            sub_op_code: SaberStrikeOpCode::StageData as i32,
                                            stage_group_guid: minigame_status.group.stage_group_guid,
                                        },
                                        saber_strike_stage_id: *saber_strike_stage_id,
                                        use_player_weapon: player.battle_classes.get(&player.active_battle_class)
                                            .and_then(|battle_class| battle_class.items.get(&EquipmentSlot::PrimaryWeapon)
                                            .and_then(|item| game_server.items().get(&item.guid)))
                                            .map(|item| item.item_type == SABER_ITEM_TYPE)
                                            .unwrap_or(false),
                                    }
                                }),
                            );
                        },
                        MinigameType::SaberDuel { .. } => {

                            if let SharedMinigameTypeData::SaberDuel { game } = &shared_minigame_data.data {
                                let start_packets = game.start(sender)?;
                                packets.extend(start_packets);
                            }
                        },

                        MinigameType::CombatZone | MinigameType::CardAssault => {},
                    }

                    packets.push(
                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: StartActiveMinigame {
                                header: MinigameHeader {
                                    stage_guid: minigame_status.group.stage_guid,
                                    sub_op_code: -1,
                                    stage_group_guid: minigame_status.group.stage_group_guid,
                                },
                            },
                        }),
                    );

                    if let MinigameReadiness::InitialPlayersLoading(players, accumulated_packets) = &mut shared_minigame_data.readiness {

                        accumulated_packets.push((sender, packets));
                        debug!(" Player {} finished loading ({} players remaining)", sender, players.len().saturating_sub(1));

                        if players.remove(&sender) && players.is_empty() {

                            debug!(" All players ready! Sending {} accumulated broadcasts to start the game", accumulated_packets.len());
                            let all_broadcasts: Vec<Broadcast> = std::mem::take(accumulated_packets)
                                .into_iter()
                                .map(|(player_guid, player_packets)| Broadcast::Single(player_guid, player_packets))
                                .collect();
                            shared_minigame_data.readiness = MinigameReadiness::Ready(Instant::now());
                            return Ok(all_broadcasts);
                        }
                    }

                    Ok(Vec::new())
                },
            })
        }
    })
}

fn handle_request_cancel_active_minigame(
    skip_if_flash: bool,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let (broadcasts, save_jobs) = game_server.lock_enforcer().write_characters(
        |characters_table_write_handle, minigame_data_lock_enforcer| {
            minigame_data_lock_enforcer.write_minigame_data(
                |minigame_data_table_write_handle, zones_lock_enforcer| {
                    zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                        leave_active_minigame_if_any(
                            LeaveMinigameTarget::Single(sender),
                            characters_table_write_handle,
                            minigame_data_table_write_handle,
                            zones_table_write_handle,
                            None,
                            skip_if_flash,
                            game_server,
                        )
                    })
                },
            )
        },
    )?;

    for (sender, job) in save_jobs {
        persist_minigame_score(sender, &job, game_server);
    }

    persist_player_credits(sender, game_server);
    persist_battle_class_xp(sender, game_server);

    Ok(broadcasts)
}

fn process_saber_duel_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let position = cursor.position();
    let data = cursor.get_ref();
    let remaining = &data[position as usize..];
    debug!(
        " SaberDuel packet received from {} - {} bytes remaining: {:x?}",
        sender,
        remaining.len(),
        &remaining[..remaining.len().min(32)]
    );

    let header = MinigameHeader::deserialize(cursor)?;
    debug!(
        " SaberDuel header: stage_guid={}, sub_op_code={}, stage_group_guid={}",
        header.stage_guid, header.sub_op_code, header.stage_group_guid
    );

    handle_minigame_packet_write(
        sender,
        game_server,
        &header,
        |_, _, _, _, shared_minigame_data, _| {
            let SharedMinigameTypeData::SaberDuel { game } = &mut shared_minigame_data.data else {
                let mut buffer = Vec::new();
                cursor.read_to_end(&mut buffer)?;
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received Saber Duel packet from unexpected game: {}, {:x?}",
                        header.sub_op_code, buffer
                    ),
                ));
            };

            match SaberDuelOpCode::try_from(header.sub_op_code) {
                Ok(op_code) => match op_code {
                    SaberDuelOpCode::PlayerReady => game.mark_player_ready(sender),
                    SaberDuelOpCode::Keypress => {
                        let event = SaberDuelKeypressEvent::deserialize(cursor)?;
                        game.handle_keypress(sender, event)
                    }
                    SaberDuelOpCode::RequestApplyForcePower => {
                        let request = SaberDuelRequestApplyForcePower::deserialize(cursor)?;
                        game.apply_force_power(sender, request.force_power)
                    }
                    _ => {
                        let mut buffer = Vec::new();
                        cursor.read_to_end(&mut buffer)?;
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::UnknownOpCode,
                            format!(
                                "Unimplemented Saber Duel op code: {:?} {:x?}",
                                op_code, buffer
                            ),
                        ))
                    }
                },
                Err(_) => {
                    let mut buffer = Vec::new();
                    cursor.read_to_end(&mut buffer)?;
                    Err(ProcessPacketError::new(
                        ProcessPacketErrorType::UnknownOpCode,
                        format!(
                            "Unknown Saber Duel packet: {}, {:x?}",
                            header.sub_op_code, buffer
                        ),
                    ))
                }
            }
        },
    )
}

pub fn handle_minigame_packet_write<T: Default>(
    sender: u32,
    game_server: &GameServer,
    header: &MinigameHeader,
    func: impl FnOnce(
        &mut MinigameStatus,
        &mut PlayerMinigameStats,
        &mut u32,
        StageConfigRef,
        &mut SharedMinigameData,
        &CharacterTableReadHandle<'_>,
    ) -> Result<T, ProcessPacketError>,
) -> Result<T, ProcessPacketError> {
    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: Vec::new(),
        write_guids: vec![player_guid(sender)],

        character_consumer: |characters_table_read_handle, _, mut characters_write, minigame_data_lock_enforcer|  {
            let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Tried to process packet for unknown player {}'s active minigame", sender),
                ));
            };

            let CharacterType::Player(player) = &mut character_write_handle.stats.character_type else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Tried to process packet for {}'s active minigame, but their character isn't a player",
                        sender
                    ),
                ));
            };

            super::world_reward::settle(sender, player, game_server)?;
            let Some(minigame_status) = &mut player.minigame_status else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process packet for {}'s active minigame (stage {}), but they aren't in an active minigame", sender, header.stage_guid)));
            };

            if header.stage_guid != minigame_status.group.stage_guid {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process packet for {}'s active minigame (stage {}), but they're in a different minigame (stage group {}, stage {})", sender, header.stage_guid, minigame_status.group.stage_group_guid, minigame_status.group.stage_guid)));
            };

            let Some(stage_config_ref) = game_server
                .minigames()
                .stage_config(minigame_status.group.stage_group_guid, minigame_status.group.stage_guid) else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame with stage config {} (stage group {}) that does not exist", sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)));
            };

            minigame_data_lock_enforcer.read_minigame_data(|_| MinigameDataLockRequest {
                read_guids: Vec::new(),
                write_guids: vec![minigame_status.group],
                minigame_data_consumer: |_, _, mut minigame_data_write, _| {
                    let Some(shared_minigame_data) = minigame_data_write.get_mut(&minigame_status.group) else {
                        return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame with stage config {} (stage group {}) that is missing shared minigame data", sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)))
                    };

                    func(minigame_status, &mut player.minigame_stats, &mut player.credits, stage_config_ref, shared_minigame_data, characters_table_read_handle)
                },
            })
        },
    })
}

fn handle_flash_payload_read_only<T: Default>(
    sender: u32,
    game_server: &GameServer,
    header: &MinigameHeader,
    func: impl FnOnce(
        &MinigameStatus,
        StageConfigRef,
        &SharedMinigameData,
    ) -> Result<T, ProcessPacketError>,
) -> Result<T, ProcessPacketError> {
    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: vec![player_guid(sender)],
        write_guids: Vec::new(),
        character_consumer: |_, characters_read, _, minigame_data_lock_enforcer|  {
            let Some(character_read_handle) = characters_read.get(&player_guid(sender)) else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Tried to process Flash payload for unknown player {}'s active minigame", sender),
                ));
            };

            let CharacterType::Player(player) = &character_read_handle.stats.character_type else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Tried to process Flash payload for {}'s active minigame, but their character isn't a player",
                        sender
                    ),
                ));
            };

            let Some(minigame_status) = &player.minigame_status else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame (stage {}), but they aren't in an active minigame", sender, header.stage_guid)));
            };

            if header.stage_guid != minigame_status.group.stage_guid {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame (stage {}), but they're in a different minigame (stage group {}, stage {})", sender, header.stage_guid, minigame_status.group.stage_group_guid, minigame_status.group.stage_guid)));
            }

            let Some(stage_config_ref) = game_server
                .minigames()
                .stage_config(minigame_status.group.stage_group_guid, minigame_status.group.stage_guid) else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame with stage config {} (stage group {}) that does not exist", sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)));
            };

            minigame_data_lock_enforcer.read_minigame_data(|_| MinigameDataLockRequest {
                read_guids: vec![minigame_status.group],
                write_guids: Vec::new(),
                minigame_data_consumer: |_, minigame_data_read, _, _| {
                    let Some(shared_minigame_data) = minigame_data_read.get(&minigame_status.group) else {
                        return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to process Flash payload for {}'s active minigame with stage config {} (stage group {}) that is missing shared minigame data", sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)))
                    };

                    func(minigame_status, stage_config_ref, shared_minigame_data)
                },
            })
        },
    })
}

#[derive(Debug, Clone)]
pub struct ScoreSaveJob {
    pub stage_guid: i32,

    pub score: i32,

    pub play_time_seconds: i32,

    pub won: bool,
}

impl ScoreSaveJob {
    pub fn new(stage_guid: i32, score: i32, play_time_seconds: i32, won: bool) -> Self {
        Self {
            stage_guid,
            score,
            play_time_seconds,
            won,
        }
    }
}

pub fn persist_minigame_score(sender: u32, job: &ScoreSaveJob, game_server: &GameServer) {
    use crate::game_server::handlers::guid::GuidTableIndexer;

    let Some(player_repos) = game_server.player_repositories() else {
        debug!(
            "[MINIGAME-SCORE] no DB connection - skipping save (player={} stage={} score={})",
            sender, job.stage_guid, job.score
        );
        return;
    };

    let player_name = match game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![player_guid(sender)],
            write_guids: Vec::new(),
            character_consumer: |_, characters_read, _, _| {
                let name = characters_read
                    .get(&player_guid(sender))
                    .and_then(|c| c.stats.name.clone())
                    .unwrap_or_else(|| format!("Player_{}", sender));
                Ok::<String, ProcessPacketError>(name)
            },
        }) {
        Ok(name) => name,
        Err(_) => format!("Player_{}", sender),
    };

    let rt = match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
        Ok(rt) => rt,
        Err(e) => {
            debug!(
                "[MINIGAME-SCORE] failed to create tokio runtime: {} \
                 (player={} stage={} score={})",
                e, sender, job.stage_guid, job.score
            );
            return;
        }
    };

    match rt.block_on(player_repos.minigame_scores.upsert_score(
        sender as u64,
        &player_name,
        job.stage_guid,
        job.score as i64,
        job.play_time_seconds,
    )) {
        Ok(result) => {
            if result.is_new_high {
                debug!(
                    "[MINIGAME-SCORE]  NEW HIGH for player={} ({}) stage={}: {} -> {} (rank #{} server-wide, times_played={})",
                    sender,
                    player_name,
                    job.stage_guid,
                    result.previous_high_score,
                    result.new_high_score,
                    result.personal_rank,
                    result.times_played,
                );
            } else if job.won {
                debug!(
                    "[MINIGAME-SCORE]  win saved for player={} ({}) stage={} score={} (high stays at {} rank #{} times_played={})",
                    sender,
                    player_name,
                    job.stage_guid,
                    job.score,
                    result.new_high_score,
                    result.personal_rank,
                    result.times_played,
                );
            } else {
                debug!(
                    "[MINIGAME-SCORE]  loss recorded for player={} ({}) stage={} (times_played={})",
                    sender, player_name, job.stage_guid, result.times_played,
                );
            }
        }
        Err(e) => {
            debug!(
                "[MINIGAME-SCORE]  DB upsert failed for player={} stage={} score={}: {}",
                sender, job.stage_guid, job.score, e
            );
        }
    }

    if job.won {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        match rt.block_on(player_repos.minigame_scores.mark_stage_completed(
            sender as u64,
            job.stage_guid,
            now,
        )) {
            Ok(()) => {
                debug!(
                    "[STAGE-UNLOCK]  marked stage_guid={} completed for player={} ({}) at epoch {}",
                    job.stage_guid, sender, player_name, now,
                );
            }
            Err(e) => {
                debug!(
                    "[STAGE-UNLOCK]  failed to write PlayerMinigameStages row for player={} stage={}: {}",
                    sender, job.stage_guid, e
                );
            }
        }
    }
}

pub fn persist_player_credits(sender: u32, game_server: &GameServer) {
    let Some(player_repos) = game_server.player_repositories() else { return; };

    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: Vec::new(),
        write_guids: vec![player_guid(sender)],
        character_consumer: |_, _, mut characters, _| {
            let Some(character) = characters.get_mut(&player_guid(sender)) else { return; };
            let CharacterType::Player(player) = &mut character.stats.character_type else { return; };
            if let Err(e) = super::world_reward::settle(sender, player, game_server) {
                debug!("[CREDITS] {}", e);
                return;
            }
            if let Some(status) = &mut player.minigame_status {
                if matches!(&status.type_data, MinigameTypeData::Daily { game } if game.has_pending_reward()) {
                    if let Err(e) = super::daily::handle(sender, status, &mut player.credits, &["retry"], game_server) {
                        debug!("[CREDITS] Daily receipt still pending for {}: {}", sender, e);
                        return;
                    }
                }
            }
            match crate::DB_RUNTIME.block_on(player_repos.player.update_credits(sender as u64, player.credits as i32)) {
                Ok(()) => debug!("[CREDITS] Persisted credits={} for player={}", player.credits, sender),
                Err(e) => debug!("[CREDITS] Failed to persist player {} credits: {}", sender, e),
            }
        },
    });
}

pub fn persist_battle_class_xp(sender: u32, game_server: &GameServer) {
    let Some(player_repos) = game_server.player_repositories() else {
        return;
    };

    let progress: Option<(u32, u32, u32, u32)> =
        match game_server
            .lock_enforcer()
            .read_characters(|_| CharacterLockRequest {
                read_guids: vec![player_guid(sender)],
                write_guids: Vec::new(),
                character_consumer: |_, characters_read, _, _| {
                    let progress = characters_read
                        .get(&player_guid(sender))
                        .and_then(|c| match &c.stats.character_type {
                            CharacterType::Player(p) => {
                                let active = p.active_battle_class;
                                p.battle_classes.get(&active).map(|bc| {
                                    let (level, xp_in_level) =
                                        level_and_progress_for_total_xp(bc.total_xp);
                                    (active, level, xp_in_level, bc.total_xp)
                                })
                            }
                            _ => None,
                        });
                    Ok::<Option<(u32, u32, u32, u32)>, ProcessPacketError>(progress)
                },
            }) {
            Ok(Some(p)) => Some(p),
            _ => None,
        };

    let Some((active_id, level, xp_in_level, total_xp)) = progress else {
        return;
    };

    let rt = &*crate::DB_RUNTIME;
    match rt.block_on(player_repos.battle_classes.set_progress(
        sender as u64,
        active_id as i32,
        level as i32,
        xp_in_level as i32,
        total_xp as i32,
    )) {
        Ok(()) => debug!(
            "[BATTLE-CLASS]  persisted XP for player={} class={} level={} total_xp={}",
            sender, active_id, level, total_xp
        ),
        Err(e) => debug!(
            "[BATTLE-CLASS]  XP persist failed for player={} class={}: {}",
            sender, active_id, e
        ),
    }
}

pub fn persist_rank_reward_items(sender: u32, item_guids: &[u32], game_server: &GameServer) {
    let Some(player_repos) = game_server.player_repositories() else {
        return;
    };
    let rt = &*crate::DB_RUNTIME;
    for &guid in item_guids {
        match rt.block_on(player_repos.inventory.add_item(
            player_guid(sender),
            guid as i32,
            1,
            guid as u64,
        )) {
            Ok(()) => debug!(
                "[RANK-REWARD]  granted + persisted reward item {} to player {}",
                guid, sender
            ),
            Err(e) => debug!(
                "[RANK-REWARD]  failed to persist reward item {} for player {}: {}",
                guid, sender, e
            ),
        }
    }
}

fn handle_flash_payload_game_result(
    parts: &[&str],
    won: bool,
    sender: u32,
    payload: &FlashPayload,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let (broadcasts, save_job) = handle_minigame_packet_write(
        sender,
        game_server,
        &payload.header,
        |minigame_status, minigame_stats, _, _, shared_minigame_data, _| {
            if parts.len() != 2 {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Expected 1 parameter in game won payload, but only found {}",
                        parts.len().saturating_sub(1)
                    ),
                ));
            }

            let MinigameReadiness::Ready(start_time) = shared_minigame_data.readiness else {
                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} sent a Flash game result payload (won: {}) for a game that isn't ready yet", sender, won)));
            };

            let total_score: i32 = parts[1].parse()?;
            minigame_status.total_score = total_score;
            minigame_status.score_entries.push(ScoreEntry {
                entry_text: "".to_string(),
                icon_set_id: 0,
                score_type: ScoreType::Total,
                score_count: total_score,
                score_max: 0,
                score_points: 0,
            });
            minigame_status.game_won = won;

            let now = Instant::now();
            let play_time_seconds = now.duration_since(start_time).as_secs() as i32;

            let save_job = Some(ScoreSaveJob {
                stage_guid: minigame_status.group.stage_guid,
                score: if won { total_score } else { 0 },
                play_time_seconds,
                won,
            });

            if won {
                minigame_stats.complete(minigame_status.group.stage_guid, total_score);
            }

            Ok((
                vec![Broadcast::Single(
                    sender,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: FlashPayload {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            payload: format!(
                                "OnGamePlayTimeMsg\t{}",
                                now.duration_since(start_time).as_millis()
                            ),
                        },
                    })],
                )],
                save_job,
            ))
        },
    )?;

    if let Some(job) = save_job {
        persist_minigame_score(sender, &job, game_server);
    }

    persist_player_credits(sender, game_server);
    persist_battle_class_xp(sender, game_server);

    Ok(broadcasts)
}

#[cfg(test)]
#[path = "daily_protocol_tests.rs"]
mod daily_protocol_tests;

#[cfg(test)]
mod card_assault_config_tests {
    use super::*;
    #[test]
    fn card_assault_exit_uses_native_leave_without_game_over() {
        let packets = card_assault_exit_packets(4000, 117);
        assert_eq!(packets.len(), 1);
        let mut tunnel = Cursor::new(&packets[0][2..]);
        let packet = TunneledPacket::<Vec<u8>>::deserialize(&mut tunnel).unwrap();
        assert_eq!(packet.inner, [0x27, 0, 0x14, 0xa0, 0x0f, 0, 0, 255, 255, 255, 255, 117, 0, 0, 0]);
    }
    #[test]
    fn card_assault_creation_waits_for_native_preparation() {
        use byteorder::LittleEndian;

        for native in [true, false] {
            let mut root: MinigamesYamlRoot = serde_yaml::from_str(
                include_str!("../../../config/minigames.yaml")
            ).unwrap();
            let portal = root.categories.iter_mut().find(|c| c.guid == 1).unwrap()
                .portal_entries.iter_mut().find(|e| e.guid == 17).unwrap();
            if !native {
                let MinigameStageGroupChild::Stage(stage) = &mut Arc::get_mut(&mut portal.stage_group).unwrap().stages[1]
                    else { panic!("Missing MP stage") };
                stage.minigame_type = MinigameType::CombatZone;
            }
            let configs = AllMinigameConfigs {
                stage_groups: BTreeMap::from([(117, (Arc::clone(&portal.stage_group), 17))]),
                categories: root.categories,
            };
            let mut status = MinigameStatus {
                group: MinigameMatchmakingGroup {
                    stage_group_guid: 117, stage_guid: 4000,
                    creation_time: Instant::now(), owner_guid: 2,
                },
                teleported_to_game: true, game_created: false, game_won: false,
                score_entries: vec![], total_score: 0, awarded_credits: 0,
                type_data: MinigameTypeData::Empty,
            };
            let broadcasts = create_active_minigame_if_uncreated(2, &configs, &mut status).unwrap();
            let Broadcast::Single(2, packets) = &broadcasts[0] else { panic!("Wrong recipient") };
            let mut tunnel = Cursor::new(&packets[1][2..]);
            let packet = TunneledPacket::<Vec<u8>>::deserialize(&mut tunnel).unwrap();
            assert_eq!(&packet.inner[..3], &[0x27, 0x00, 0x11]);

            let mut reader = Cursor::new(packet.inner.as_slice());
            assert_eq!(packet.inner[3 + 12 + 6 * 4 + 2 + 3 * 65 + 4 + 4], u8::from(!native));
            reader.set_position(3 + 12 + 6 * 4 + 2 + 3 * 65 + 4 + 5);
            let preload = <String as DeserializePacket>::deserialize(&mut reader).unwrap();
            assert_eq!(preload, if native { "TradingCardAssets.txt" } else { "" });
            assert_eq!(reader.read_u32::<LittleEndian>().unwrap(), 0);
            assert_eq!(reader.read_u8().unwrap(), 0);
            assert_eq!(reader.read_i32::<LittleEndian>().unwrap(), 4000);
            assert_eq!(packet.inner.len() as u64 - reader.position(), 15);
        }
    }

    #[test]
    fn card_assault_portal_links_directly_to_native_stage() {
        let root:MinigamesYamlRoot=serde_yaml::from_str(include_str!("../../../config/minigames.yaml")).unwrap();
        let popular=root.categories.iter().find(|c|c.guid==1).unwrap();
        let portal=popular.portal_entries.iter().find(|e|e.guid==17).unwrap();
        assert!(!portal.is_flash);assert!(portal.is_popular);
        assert_eq!(portal.stage_group.stage_select_map_name,"CardAssaultPortal");
        let (groups,stages)=portal.stage_group.to_stage_group_definition(17);
        assert_eq!(stages.len(),53);assert!(stages.iter().all(|s|s.portal_entry_guid==17));
        let root=groups.iter().find(|g|g.guid==117).unwrap();
        let mp=root.group_links.iter().find(|l|l.short_name=="mp").unwrap();
        assert_eq!(mp.child_stage_definition_guid,4000);assert_eq!(mp.child_stage_group_definition_guid,0);
        let MinigameStageGroupChild::StageGroup(sp)=&portal.stage_group.stages[0] else {panic!()};
        assert!(sp.enabled); assert_eq!(sp.guid,116);
        assert_eq!(sp.stage_select_map_name,"CardAssaultSeries1");
        let enabled:Vec<_>=sp.stages.iter().filter_map(|child|match child {
            MinigameStageGroupChild::Stage(s) if s.enabled=>Some(s.guid),_=>None
        }).collect();
        assert_eq!(enabled,(4001..=4032).collect::<Vec<_>>());
        let MinigameStageGroupChild::Stage(mp)=&portal.stage_group.stages[1] else {panic!()};
        assert_eq!(mp.zone_template_guid,200);assert!(matches!(mp.minigame_type,MinigameType::CardAssault));
        let MinigameStageGroupChild::StageGroup(sp2)=&portal.stage_group.stages[2] else {panic!()};
        assert_eq!(sp2.guid,126); assert_eq!(sp2.stage_select_map_name,"CardAssaultSeries2");

        let expected=[4040,4041,4042,4043,4056,4057,4058,4048,4049,4050,4044,4045,4046,4047,4051,4052,4053,4054,4055,4059];
        assert_eq!(sp2.stages.len(),expected.len());
        for (index,(child,guid)) in sp2.stages.iter().zip(expected).enumerate() {
            let MinigameStageGroupChild::Stage(stage)=child else {panic!()};
            assert!(stage.enabled); assert_eq!(stage.guid,guid);
            assert_eq!(stage.short_name,format!("stage{:02}",index+1));
            assert_eq!(stage.name_id,53771+index as u32);
            assert_eq!(stage.require_previous_completed,index>0);
        }
    }
}

fn handle_flash_payload(
    payload: FlashPayload,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let parts: Vec<&str> = payload.payload.split('\t').collect();
    if parts.is_empty() {
        return Ok(vec![]);
    }

    if !matches!(
        parts[0],
        "FRServer_GameClose" | "FRServer_RequestStageId" | "FRServer_Pause"
    ) {
        let daily_result = handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |status, _, credits, _, _, _| {
                if matches!(status.type_data, MinigameTypeData::Daily { .. }) {
                    super::daily::handle(sender, status, credits, &parts, game_server).map(Some)
                } else {
                    Ok(None)
                }
            },
        )?;
        if let Some(broadcasts) = daily_result {
            return Ok(broadcasts);
        }
    }

    match parts[0] {
        "FRServer_RequestStageId" => handle_flash_payload_read_only(
            sender,
            game_server,
            &payload.header,
            |minigame_status, stage_config_ref, _| {
                Ok(vec![Broadcast::Single(
                    sender,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: FlashPayload {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            payload: format!(
                                "VOnServerSetStageIdMsg\t{}",
                                stage_config_ref.stage_number
                            ),
                        },
                    })],
                )])
            },
        ),
        "FRServer_ScoreInfo" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |minigame_status, _, _, _, _, _| {
                if parts.len() == 7 {
                    let icon_set_id = parts[2].parse()?;
                    let score_type = ScoreType::try_from_primitive(parts[3].parse()?)
                        .unwrap_or(ScoreType::Counter);
                    let score_count = parts[4].parse()?;
                    let score_max = parts[5].parse()?;
                    let score_points = parts[6].parse()?;

                    if score_type == ScoreType::Total {
                        minigame_status.total_score = score_count;
                    }

                    minigame_status.score_entries.push(ScoreEntry {
                        entry_text: parts[1].to_string(),
                        icon_set_id,
                        score_type,
                        score_count,
                        score_max,
                        score_points,
                    });
                    Ok(vec![])
                } else {
                    Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Expected 6 parameters in score info payload, but only found {}",
                            parts.len().saturating_sub(1)
                        ),
                    ))
                }
            },
        ),
        "FRServer_EndRoundNoValidation" => {
            let result = handle_minigame_packet_write(
                sender,
                game_server,
                &payload.header,
                |minigame_status, _, player_credits, stage_config, _, _| {
                    if parts.len() == 2 {
                        let round_score = parts[1].parse()?;
                        let (mut broadcasts, awarded_credits) = award_credits(
                            sender,
                            player_credits,
                            minigame_status,
                            &stage_config.stage_config,
                            round_score,
                        )?;

                        broadcasts.push(Broadcast::Single(
                            sender,
                            vec![GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: FlashPayload {
                                    header: MinigameHeader {
                                        stage_guid: minigame_status.group.stage_guid,
                                        sub_op_code: -1,
                                        stage_group_guid: minigame_status.group.stage_group_guid,
                                    },
                                    payload: format!(
                                        "OnShowEndRoundScreenMsg\t{}",
                                        awarded_credits
                                    ),
                                },
                            })],
                        ));

                        Ok(broadcasts)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 1 parameter in end round payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                },
            );

            persist_player_credits(sender, game_server);
            persist_battle_class_xp(sender, game_server);
            result
        }
        "FRServer_GameWon" => {
            handle_flash_payload_game_result(&parts, true, sender, &payload, game_server)
        }
        "FRServer_GameLost" => {
            handle_flash_payload_game_result(&parts, false, sender, &payload, game_server)
        }
        "FRServer_GameClose" => handle_request_cancel_active_minigame(false, sender, game_server),
        "FRServer_StatUpdate" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, minigame_stats, _, _, _, _| {
                if parts.len() == 3 {
                    let trophy_guid = parts[1].parse()?;
                    let delta = parts[2].parse()?;
                    minigame_stats.update_trophy_progress(trophy_guid, delta);
                    Ok(vec![])
                } else {
                    Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Expected 2 parameters in stat update payload, but only found {}",
                            parts.len().saturating_sub(1)
                        ),
                    ))
                }
            },
        ),

        "FRServer_Pause" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| {
                if parts.len() == 2 {
                    let pause = parts[1].parse::<bool>().map_err(|e| {
                        ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Bad pause flag '{}' from player {}: {}",
                                parts[1], sender, e
                            ),
                        )
                    })?;
                    shared_minigame_data.data.pause_or_resume(sender, pause)
                } else {
                    Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Expected 1 parameter in pause payload, but only found {}",
                            parts.len().saturating_sub(1)
                        ),
                    ))
                }
            },
        ),
        "OnConnectMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, characters_table_read_handle| {
                match &mut shared_minigame_data.data {
                    SharedMinigameTypeData::FleetCommander { game } => {
                        game.connect(sender, characters_table_read_handle)
                    }
                    SharedMinigameTypeData::ForceConnection { game } => {
                        game.connect(sender, characters_table_read_handle)
                    }
                    _ => Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Received connect message for unexpected game from player {sender}"
                        ),
                    )),
                }
            },
        ),
        "OnPlayerReadyMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => game.mark_player_ready(sender),
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received player ready message for unexpected game from player {sender}"
                    ),
                )),
            },
        ),
        "OnSelectNewColumnMsg" => handle_flash_payload_read_only(
            sender,
            game_server,
            &payload.header,
            |_, _, shared_minigame_data| match &shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => {
                    if parts.len() == 3 {
                        let col = parts[1].parse()?;
                        let player_index = parts[2].parse()?;
                        game.select_column(sender, col, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 2 parameters in select column payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received select column message for unexpected game from player {sender}"
                    ),
                )),
            },
        ),
        "OnRequestDropPieceMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => {
                    if parts.len() == 3 {
                        let col = parts[1].parse()?;
                        let player_index = parts[2].parse()?;
                        game.drop_piece(sender, col, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 2 parameters in drop piece payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Received drop piece message for unexpected game from player {sender}"),
                )),
            },
        ),
        "OnTogglePowerUpMsg" => handle_flash_payload_read_only(
            sender,
            game_server,
            &payload.header,
            |_, _, shared_minigame_data| match &shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => {
                    if parts.len() == 3 {
                        let powerup = parts[1].parse()?;
                        let player_index = parts[2].parse()?;
                        game.toggle_powerup(sender, powerup, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 2 parameters in toggle powerup payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received toggle powerup message for unexpected game from player {sender}"
                    ),
                )),
            },
        ),
        "OnRequestUseLightPowerUpMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => {
                    if parts.len() == 6 {
                        let row1 = parts[1].parse()?;
                        let col1 = parts[2].parse()?;
                        let row2 = parts[3].parse()?;
                        let col2 = parts[4].parse()?;
                        let player_index = parts[5].parse()?;
                        game.use_swap_powerup(sender, row1, col1, row2, col2, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 5 parameters in swap piece payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received swap powerup request for unexpected game from player {sender}"
                    ),
                )),
            },
        ),
        "OnRequestUseDarkPowerUpMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::ForceConnection { game } => {
                    if parts.len() == 4 {
                        let row = parts[1].parse()?;
                        let col = parts[2].parse()?;
                        let player_index = parts[3].parse()?;
                        game.use_delete_powerup(sender, row, col, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 3 parameters in delete piece payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received delete powerup request for unexpected game from player {sender}"
                    ),
                )),
            },
        ),
        "OnRequestPlaceShipMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::FleetCommander { game } => {
                    if parts.len() == 6 {
                        let ship_size = parts[1].parse()?;
                        let flipped = parts[2].parse::<u8>()? == 1;
                        let row = parts[3].parse()?;
                        let col = parts[4].parse()?;
                        let player_index = parts[5].parse()?;
                        game.place_ship(sender, ship_size, flipped, row, col, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 5 parameters in place ship request, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Received place ship request for unexpected game from player {sender}"),
                )),
            },
        ),
        "OnRequestBombGridMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::FleetCommander { game } => {
                    if parts.len() == 4 {
                        let row = parts[1].parse()?;
                        let col = parts[2].parse()?;
                        let player_index = parts[3].parse()?;
                        game.hit(sender, row, col, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 3 parameters in bomb grid request, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Received bomb grid request for unexpected game from player {sender}"),
                )),
            },
        ),
        "OnRequestUsePowerUpMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| match &mut shared_minigame_data.data {
                SharedMinigameTypeData::FleetCommander { game } => {
                    if parts.len() == 5 {
                        let powerup = parts[1].parse()?;
                        let row = parts[2].parse()?;
                        let col = parts[3].parse()?;
                        let attacker_index = parts[4].parse()?;
                        game.use_powerup(sender, row, col, attacker_index, powerup)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 4 parameters in use powerup request, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received use powerup request for unexpected game from player {sender}"
                    ),
                )),
            },
        ),

        "OnFinishedPowerUpAnimMsg" => handle_minigame_packet_write(
            sender,
            game_server,
            &payload.header,
            |_, _, _, _, shared_minigame_data, _| {
                match &mut shared_minigame_data.data {
                SharedMinigameTypeData::FleetCommander { game } => {
                    if parts.len() == 2 {
                        let player_index = parts[1].parse()?;
                        game.complete_powerup_animation(sender, player_index)
                    } else {
                        Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Expected 1 parameter in complete powerup animation payload, but only found {}",
                                parts.len().saturating_sub(1)
                            ),
                        ))
                    }
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Received complete powerup animation payload for unexpected game from player {sender}"
                    ),
                )),
            }
            },
        ),
        _ => Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Received unknown Flash payload {} in stage {}, stage group {} from player {}",
                payload.payload, payload.header.stage_guid, payload.header.stage_group_guid, sender
            ),
        )),
    }
}

pub fn create_active_minigame_if_uncreated(
    sender: u32,
    minigames: &AllMinigameConfigs,
    minigame_status: &mut MinigameStatus,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let Some(StageConfigRef {
        stage_config,
        portal_entry_guid,
        ..
    }) = minigames.stage_config(
        minigame_status.group.stage_group_guid,
        minigame_status.group.stage_guid,
    )
    else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} requested creation of unknown stage {} (stage group {})",
                sender, minigame_status.group.stage_guid, minigame_status.group.stage_group_guid
            ),
        ));
    };

    if minigame_status.game_created {
        return Ok(Vec::new());
    }
    minigame_status.game_created = true;

    Ok(vec![Broadcast::Single(
        sender,
        vec![
            GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: ActiveMinigameCreationResult {
                    header: MinigameHeader {
                        stage_guid: minigame_status.group.stage_guid,
                        sub_op_code: -1,
                        stage_group_guid: minigame_status.group.stage_group_guid,
                    },
                    was_successful: true,
                },
            }),
            GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: CreateActiveMinigame {
                    header: MinigameHeader {
                        stage_guid: minigame_status.group.stage_guid,
                        sub_op_code: -1,
                        stage_group_guid: minigame_status.group.stage_group_guid,
                    },
                    name_id: stage_config.name_id(),
                    icon_set_id: stage_config.start_screen_icon_id(),
                    description_id: stage_config.description_id(),
                    difficulty: stage_config.difficulty(),
                    battle_class_type: 0,
                    portal_entry_guid,
                    unknown7: false,
                    unknown8: false,
                    reward_bundle1: RewardBundle::default(),
                    reward_bundle2: RewardBundle::default(),
                    reward_bundle3: RewardBundle::default(),
                    reward_bundles: vec![],
                    unknown13: false,
                    unknown14: false,
                    unknown15: false,
                    unknown16: false,
                    show_end_score_screen: !matches!(stage_config.minigame_type(), MinigameType::CardAssault),

                    preload_asset_file: if matches!(stage_config.minigame_type(), MinigameType::CardAssault) {
                        "TradingCardAssets.txt".to_string()
                    } else {
                        String::new()
                    },
                    unknown19: 0,
                    unknown20: false,
                    stage_definition_guid: minigame_status.group.stage_guid,
                    unknown22: false,
                    unknown23: false,
                    unknown24: false,
                    unknown25: 0,
                    unknown26: 0,
                    unknown27: 0,
                },
            }),
        ],
    )])
}

fn award_credits(
    sender: u32,
    player_credits: &mut u32,
    minigame_status: &mut MinigameStatus,
    stage_config: &MinigameStageConfig,
    score: i32,
) -> Result<(Vec<Broadcast>, u32), ProcessPacketError> {
    let awarded_credits =
        evaluate_score_to_credits_expression(stage_config.score_to_credits_expression(), score)?
            .max(0) as u32;

    minigame_status.awarded_credits = minigame_status
        .awarded_credits
        .saturating_add(awarded_credits);

    let new_credits = player_credits.saturating_add(awarded_credits);
    *player_credits = new_credits;

    let broadcasts = vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: UpdateCredits { new_credits },
        })],
    )];

    Ok((broadcasts, awarded_credits))
}

fn card_assault_exit_packets(stage: i32, group: i32) -> Vec<Vec<u8>> {

    vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: LeaveActiveMinigame {
            header: MinigameHeader { stage_guid: stage, sub_op_code: -1, stage_group_guid: group },
        },
    })]
}

fn leave_active_minigame_single_player_if_any(
    sender: u32,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    zones_table_write_handle: &mut ZoneTableWriteHandle<'_>,
    shared_minigame_data: &SharedMinigameData,
    stage_config: &MinigameStageConfig,
    game_server: &GameServer,
) -> Result<(Vec<Broadcast>, Option<ScoreSaveJob>), ProcessPacketError> {
    let play_time_seconds = match shared_minigame_data.readiness {
        MinigameReadiness::Ready(start_time) => {
            i32::try_from(Instant::now().duration_since(start_time).as_secs() as i64)
                .unwrap_or_default()
        }
        _ => 0,
    };

    let mut granted_reward_items: Vec<u32> = Vec::new();
    let (mut broadcasts, previous_location, skip, save_job) = characters_table_write_handle
        .update_value_indices(player_guid(sender), |possible_character_write_handle, _| {
            let Some(character_write_handle) = possible_character_write_handle else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Tried to end unknown player {}'s active minigame", sender),
                ));
            };

            let CharacterType::Player(player) = &mut character_write_handle.stats.character_type
            else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                    "Tried to end player {}'s active minigame, but their character isn't a player",
                    sender
                ),
                ));
            };

            let previous_location = player.previous_location.clone();

            crate::card_assault::redemption::settle(sender, player, game_server)?;
            let Some(minigame_status) = &mut player.minigame_status else {
                return Ok((Vec::new(), previous_location, true, None));
            };

            if matches!(&minigame_status.type_data, MinigameTypeData::Daily { game } if game.has_pending_reward()) {
                super::daily::handle(sender, minigame_status, &mut player.credits, &["retry"], game_server)?;
            }
            let removal_result = shared_minigame_data.remove_player(sender, minigame_status)?;
            debug!(" remove_player result: game_won={}, score_entries={}, total_score={}",
                minigame_status.game_won, minigame_status.score_entries.len(), minigame_status.total_score);

            let save_job = match stage_config.minigame_type() {
                MinigameType::SaberDuel { .. }
                | MinigameType::Flash {
                    game_type:
                        FlashMinigameType::FleetCommander | FlashMinigameType::ForceConnection,
                    ..
                } => {
                    let score = if minigame_status.game_won {
                        minigame_status.total_score
                    } else {
                        0
                    };
                    if minigame_status.game_won {
                        player
                            .minigame_stats
                            .complete(minigame_status.group.stage_guid, minigame_status.total_score);
                    }
                    debug!(
                        "[MINIGAME-SCORE]  Capturing ScoreSaveJob from leave path: stage_guid={} score={} won={} play_time_s={}",
                        minigame_status.group.stage_guid,
                        score,
                        minigame_status.game_won,
                        play_time_seconds,
                    );
                    Some(ScoreSaveJob::new(
                        minigame_status.group.stage_guid,
                        score,
                        play_time_seconds,
                        minigame_status.game_won,
                    ))
                }
                _ => None,
            };

            let mut broadcasts = if minigame_status.awarded_credits > 0 || super::daily::is_daily(stage_config.minigame_type()) {
                Vec::new()
            } else {
                award_credits(
                    sender,
                    &mut player.credits,
                    minigame_status,
                    stage_config,
                    minigame_status.total_score,
                )?
                .0
            };

            broadcasts.extend(removal_result.broadcasts);

            let awarded_battle_class_xp = evaluate_score_to_credits_expression(
                stage_config.score_to_battle_class_xp_expression(),
                minigame_status.total_score,
            )
            .map(|xp| xp.max(0) as u32)
            .unwrap_or(0);
            let active_battle_class_id = player.active_battle_class;

            let mut crossed_rewards: Vec<u32> = Vec::new();

            let mut rank_up_ding: Option<bool> = None;
            let battle_class_progress: Option<(u32, u32, u32)> =
                if awarded_battle_class_xp > 0 {
                    player
                        .battle_classes
                        .get_mut(&active_battle_class_id)
                        .map(|bc| {
                            let old_total_xp = bc.total_xp;
                            bc.total_xp = bc.total_xp.saturating_add(awarded_battle_class_xp);
                            crossed_rewards = rank_rewards_crossed(
                                active_battle_class_id,
                                old_total_xp,
                                bc.total_xp,
                            );
                            let (old_level, _) = level_and_progress_for_total_xp(old_total_xp);
                            let (level, xp_in_level) =
                                level_and_progress_for_total_xp(bc.total_xp);
                            if level > old_level {

                                let old_named_rank = (old_level - 1) / 3;
                                let new_named_rank = (level - 1) / 3;
                                rank_up_ding = Some(new_named_rank > old_named_rank);
                            }
                            (level, xp_in_level, bc.total_xp)
                        })
                } else {
                    None
                };

            let mut last_packets = if matches!(stage_config.minigame_type(), MinigameType::CardAssault) {
                crate::card_assault::bridge::leave(player_guid(sender));
                card_assault_exit_packets(minigame_status.group.stage_guid, minigame_status.group.stage_group_guid)
            } else { vec![
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: FlashPayload {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            payload: if minigame_status.game_won {
                                "OnGameWonMsg".to_string()
                            } else {
                                "OnGameLostMsg".to_string()
                            },
                        },
                    }),
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: ActiveMinigameEndScore {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            scores: minigame_status.score_entries.clone(),
                            unknown2: true,
                        },
                    }),
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: UpdateActiveMinigameRewards {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            reward_bundle1: RewardBundle {
                                unknown1: false,
                                credits: minigame_status.awarded_credits,
                                battle_class_xp: awarded_battle_class_xp,
                                unknown4: 0,
                                unknown5: 0,
                                unknown6: 0,
                                unknown7: 0,
                                unknown8: 0,
                                unknown9: 0,
                                unknown10: 0,
                                unknown11: 0,
                                unknown12: 0,
                                unknown13: 0,
                                icon_set_id: 0,
                                name_id: 0,
                                entries: vec![],
                                unknown17: 0,
                            },
                            unknown1: 0,
                            unknown2: 0,
                            reward_bundle2: RewardBundle::default(),
                            earned_trophies: vec![],
                        },
                    }),
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: EndActiveMinigame {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                            won: minigame_status.game_won,
                            unknown2: 0,
                            unknown3: 0,
                            unknown4: 0,
                        },
                    }),
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: LeaveActiveMinigame {
                            header: MinigameHeader {
                                stage_guid: minigame_status.group.stage_guid,
                                sub_op_code: -1,
                                stage_group_guid: minigame_status.group.stage_group_guid,
                            },
                        },
                    }),
                ] };

            if let Some((level, xp_in_level, total_xp)) = battle_class_progress {
                last_packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UpdateProfileExperience {
                        profile_id: active_battle_class_id,
                        level,
                        xp_in_level,
                        total_xp,
                    },
                }));
            }

            if let Some(is_major_rank_up) = rank_up_ding {
                let ding_script = if is_major_rank_up {
                    "UIGlobal.showBattleClassDing"
                } else {
                    "UIGlobal.showBattleClassMiniDing"
                };
                last_packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: ExecuteScriptWithStringParams {
                        script_name: ding_script.to_string(),
                        params: vec![],
                    },
                }));
            }

            for &reward_guid in &crossed_rewards {
                player.inventory.insert(reward_guid);
                if let Some(item_def) = game_server.items().get(&reward_guid) {
                    last_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: AddItems {
                            data: AddItemsData {
                                item: Item {
                                    definition_id: reward_guid,
                                    tint: 0,
                                    guid: reward_guid,
                                    quantity: 1,
                                    num_consumed: 0,
                                    last_use_time: 0,
                                    market_data: MarketData::None,
                                    unknown2: false,
                                },
                                definition: item_def.clone(),
                            },
                        },
                    }));
                }
                granted_reward_items.push(reward_guid);
            }

            let last_broadcast = Broadcast::Single(sender, last_packets);

            broadcasts.push(Broadcast::Single(
                sender,
                vec![GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: game_server
                        .minigames()
                        .stage_group_instance(minigame_status.group.stage_group_guid, player)?,
                })],
            ));
            broadcasts.push(last_broadcast);

            player.minigame_status = None;

            Ok((broadcasts, previous_location, false, save_job))
        })?;

    if skip {
        return Ok((Vec::new(), save_job));
    }

    if !granted_reward_items.is_empty() {
        persist_rank_reward_items(sender, &granted_reward_items, game_server);
    }

    let instance_guid = game_server.get_or_create_instance(
        characters_table_write_handle,
        zones_table_write_handle,
        previous_location.template_guid,
        1,
    )?;
    let teleport_broadcasts: Result<Vec<Broadcast>, ProcessPacketError> = teleport_to_zone!(
        characters_table_write_handle,
        sender,
        zones_table_write_handle,
        &zones_table_write_handle
            .get(instance_guid)
            .unwrap_or_else(|| panic!(
                "Zone instance {} should have been created or already exist but is missing",
                instance_guid
            ))
            .read(),
        Some(previous_location.pos),
        Some(previous_location.rot),
        game_server.mounts(),
        game_server,
    );
    broadcasts.append(&mut teleport_broadcasts?);

    Ok((broadcasts, save_job))
}

enum MatchmakingRemovalMode {
    Skip,
    NoTeleport,
    Teleport(PreviousLocation),
}

fn remove_single_player_from_matchmaking(
    player: u32,
    stage_group_guid: i32,
    stage_guid: i32,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    zones_table_write_handle: &mut ZoneTableWriteHandle<'_>,
    message_id: Option<u32>,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let removal_mode = characters_table_write_handle.update_value_indices(player_guid(player), |possible_character_write_handle, _| {
        let Some(character_write_handle) = possible_character_write_handle else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!("Tried to remove unknown player {} from matchmaking", player),
            ));
        };

        let CharacterType::Player(player) = &mut character_write_handle.stats.character_type else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Tried to remove player {} from matchmaking, but their character isn't a player",
                    player
                ),
            ));
        };

        let Some(minigame_status) = &player.minigame_status else {
            return Ok(MatchmakingRemovalMode::Skip);
        };

        let mode = if minigame_status.teleported_to_game {
            MatchmakingRemovalMode::Teleport(player.previous_location.clone())
        } else {
            MatchmakingRemovalMode::NoTeleport
        };

        player.minigame_status = None;

        Ok(mode)
    })?;

    let mut broadcasts = Vec::new();
    let mut result_packets = vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: ActiveMinigameCreationResult {
            header: MinigameHeader {
                stage_guid,
                sub_op_code: -1,
                stage_group_guid,
            },
            was_successful: false,
        },
    })];
    if let Some(message) = message_id {
        result_packets.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: SendStringId {
                sender_guid: player_guid(player),
                message_id: message,
                is_anonymous: true,
                unknown2: false,
                is_action_bar_message: true,
                action_bar_text_color: ActionBarTextColor::Yellow,
                target_guid: 0,
                owner_guid: 0,
                unknown7: 0,
            },
        }));
    }
    broadcasts.push(Broadcast::Single(player, result_packets));

    if let MatchmakingRemovalMode::Teleport(previous_location) = removal_mode {
        let instance_guid = game_server.get_or_create_instance(
            characters_table_write_handle,
            zones_table_write_handle,
            previous_location.template_guid,
            1,
        )?;

        let teleport_result: Result<Vec<Broadcast>, ProcessPacketError> = teleport_to_zone!(
            characters_table_write_handle,
            player,
            zones_table_write_handle,
            &zones_table_write_handle
                .get(instance_guid)
                .unwrap_or_else(|| panic!(
                    "Zone instance {} should have been created or already exist but is missing",
                    instance_guid
                ))
                .read(),
            Some(previous_location.pos),
            Some(previous_location.rot),
            game_server.mounts(),
            game_server,
        );
        broadcasts.append(&mut teleport_result?);
    }

    Ok(broadcasts)
}

fn leave_or_remove_single_player_from_matchmaking(
    sender: u32,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    zones_table_write_handle: &mut ZoneTableWriteHandle<'_>,
    shared_minigame_data: &SharedMinigameData,
    stage_group_guid: i32,
    stage_config: &MinigameStageConfig,
    is_matchmaking: bool,
    matchmaking_removal_message_id: Option<u32>,
    game_server: &GameServer,
) -> Result<(Vec<Broadcast>, Option<(u32, ScoreSaveJob)>), ProcessPacketError> {
    if is_matchmaking {
        remove_single_player_from_matchmaking(
            sender,
            stage_group_guid,
            stage_config.guid(),
            characters_table_write_handle,
            zones_table_write_handle,
            matchmaking_removal_message_id,
            game_server,
        )
        .map(|broadcasts| (broadcasts, None))
    } else {
        let (broadcasts, save_job) = leave_active_minigame_single_player_if_any(
            sender,
            characters_table_write_handle,
            zones_table_write_handle,
            shared_minigame_data,
            stage_config,
            game_server,
        )?;
        Ok((broadcasts, save_job.map(|job| (sender, job))))
    }
}

#[derive(Debug)]
pub enum LeaveMinigameTarget {
    Single(u32),
    Group(MinigameMatchmakingGroup),
}

pub fn leave_active_minigame_if_any(
    target: LeaveMinigameTarget,
    characters_table_write_handle: &mut CharacterTableWriteHandle<'_>,
    minigame_data_table_write_handle: &mut MinigameDataTableWriteHandle<'_>,
    zones_table_write_handle: &mut ZoneTableWriteHandle<'_>,
    matchmaking_removal_message_id: Option<u32>,
    skip_if_flash: bool,
    game_server: &GameServer,
) -> Result<(Vec<Broadcast>, Vec<(u32, ScoreSaveJob)>), ProcessPacketError> {
    let group = match target {
        LeaveMinigameTarget::Single(sender) => {
            let Some(group) = characters_table_write_handle
                .index4(player_guid(sender))
                .cloned()
            else {
                return Ok((Vec::new(), Vec::new()));
            };

            group
        }
        LeaveMinigameTarget::Group(group) => group,
    };

    let Some(StageConfigRef { stage_config, .. }) = game_server
        .minigames()
        .stage_config(group.stage_group_guid, group.stage_guid)
    else {
        return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to end target {:?}'s active minigame with stage config {} (stage group {}) that does not exist", target, group.stage_guid, group.stage_group_guid)));
    };

    let Some(shared_minigame_data) = minigame_data_table_write_handle.get(group) else {
        return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Tried to end target {:?}'s active minigame with shared minigame data {} (stage group {}) that does not exist", target, group.stage_guid, group.stage_group_guid)));
    };
    let minigame_data_read_handle = shared_minigame_data.read();
    let is_matchmaking = matches!(
        minigame_data_read_handle.readiness,
        MinigameReadiness::Matchmaking
    );

    if skip_if_flash && matches!(stage_config.minigame_type(), MinigameType::Flash { .. }) {
        return Ok((Vec::new(), Vec::new()));
    }

    let mut broadcasts = Vec::new();

    let mut save_jobs: Vec<(u32, ScoreSaveJob)> = Vec::new();

    let is_multiplayer_match = stage_config.max_players() >= 2 && !is_matchmaking;
    let players_before_leave = characters_table_write_handle.keys_by_index4(&group).count() as u32;

    if let LeaveMinigameTarget::Single(sender) = target {
        let leave_result = leave_or_remove_single_player_from_matchmaking(
            sender,
            characters_table_write_handle,
            zones_table_write_handle,
            &minigame_data_read_handle,
            group.stage_group_guid,
            &stage_config,
            is_matchmaking,
            matchmaking_removal_message_id,
            game_server,
        );
        match leave_result {
            Ok((mut leave_broadcasts, save_job)) => {
                broadcasts.append(&mut leave_broadcasts);
                if let Some(job) = save_job {
                    save_jobs.push(job);
                }
            }
            Err(err) => debug!(
                "Unable to remove player {} from minigame (stage group {}, stage {}): {}",
                sender, group.stage_group_guid, group.stage_guid, err
            ),
        }
    }

    let remaining_players = characters_table_write_handle.keys_by_index4(&group).count() as u32;
    let is_group_removal = matches!(target, LeaveMinigameTarget::Group { .. });

    let opponent_forfeited = is_multiplayer_match
        && players_before_leave >= 2
        && remaining_players > 0
        && matches!(target, LeaveMinigameTarget::Single(_));

    if opponent_forfeited {
        debug!(
            " Opponent forfeited! Awarding win to {} remaining player(s)",
            remaining_players
        );

        let member_guids: Vec<u64> = characters_table_write_handle
            .keys_by_index4(&group)
            .collect();

        for member_guid in member_guids.iter() {
            if let Some(short_member_guid) = shorten_player_guid(*member_guid).ok() {
                if let Some(character) =
                    characters_table_write_handle.get(player_guid(short_member_guid))
                {
                    let mut char_write = character.write();
                    if let CharacterType::Player(player) = &mut char_write.stats.character_type {
                        if let Some(minigame_status) = &mut player.minigame_status {
                            debug!(
                                " Setting game_won=true for player {} (opponent forfeited)",
                                short_member_guid
                            );
                            minigame_status.game_won = true;
                        }
                    }
                }
            }
        }

        for member_guid in member_guids {
            let other_player_leave_result =
                shorten_player_guid(member_guid).and_then(|short_member_guid| {
                    leave_or_remove_single_player_from_matchmaking(
                        short_member_guid,
                        characters_table_write_handle,
                        zones_table_write_handle,
                        &minigame_data_read_handle,
                        group.stage_group_guid,
                        &stage_config,
                        is_matchmaking,
                        matchmaking_removal_message_id,
                        game_server,
                    )
                });

            match other_player_leave_result {
                Ok((mut leave_broadcasts, save_job)) => {
                    broadcasts.append(&mut leave_broadcasts);
                    if let Some(job) = save_job {
                        save_jobs.push(job);
                    }
                }
                Err(err) => info!(
                    "Unable to remove winning player {} from minigame after opponent forfeit: {}",
                    member_guid, err
                ),
            }
        }

        drop(minigame_data_read_handle);
        minigame_data_table_write_handle.remove(group);
    } else if (remaining_players < stage_config.min_players() && !is_matchmaking)
        || is_group_removal
    {
        let member_guids: Vec<u64> = characters_table_write_handle
            .keys_by_index4(&group)
            .collect();
        for member_guid in member_guids {
            let other_player_leave_result =
                shorten_player_guid(member_guid).and_then(|short_member_guid| {
                    leave_or_remove_single_player_from_matchmaking(
                        short_member_guid,
                        characters_table_write_handle,
                        zones_table_write_handle,
                        &minigame_data_read_handle,
                        group.stage_group_guid,
                        &stage_config,
                        is_matchmaking,
                        matchmaking_removal_message_id,
                        game_server,
                    )
                });

            match other_player_leave_result {
                Ok((mut leave_broadcasts, save_job)) => {
                    broadcasts.append(&mut leave_broadcasts);
                    if let Some(job) = save_job {
                        save_jobs.push(job);
                    }
                }
                Err(err) => info!("Unable to remove other player {} from minigame (stage group {}, stage {}) that does not have enough players: {}", member_guid, group.stage_group_guid, group.stage_guid, err),
            }
        }

        drop(minigame_data_read_handle);
        minigame_data_table_write_handle.remove(group);
    }

    Ok((broadcasts, save_jobs))
}

fn evaluate_score_to_credits_expression(
    score_to_credits_expression: &str,
    score: i32,
) -> Result<i32, Error> {
    let context = context_map! {
        "x" => evalexpr::Value::Float(score as f64),
    }
    .unwrap_or_else(|_| {
        panic!(
            "Couldn't build expression evaluation context for score {}",
            score
        )
    });

    let result = eval_with_context(score_to_credits_expression, &context).map_err(|err| {
        Error::new(
            ErrorKind::InvalidData,
            format!(
                "Unable to evaluate score-to-credits expression for score {}: {}",
                score, err
            ),
        )
    })?;

    let Value::Float(credits) = result else {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!(
                "Score-to-credits expression did not return an integer for score {}, returned: {}",
                score, result
            ),
        ));
    };

    i32::try_from(credits.round() as i64).map_err(|err| {
        Error::new(
            ErrorKind::InvalidData,
            format!(
                "Score-to-credits expression returned float that could not be converted to an integer for score {}: {}, {}",
                score,
                credits,
                err
            ),
        )
    })
}
