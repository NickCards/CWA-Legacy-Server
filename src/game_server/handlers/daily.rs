
use super::{
    character::{MinigameMatchmakingGroup, MinigameStatus},
    minigame::{FlashMinigameType, MinigameTypeData},
};
use crate::{
    database::repositories::player_minigame_scores::DailyStatus,
    game_server::{
        packets::{
            client_update::UpdateCredits,
            daily::{AddDailyMinigame, UpdateDailyMinigame},
            minigame::{FlashPayload, MinigameHeader, ScoreEntry, ScoreType},
            tunnel::TunneledPacket,
            GamePacket,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
};
use rand::{seq::SliceRandom, thread_rng, Rng};
use rand_distr::{Distribution, WeightedAliasIndex};
use serde::Deserialize;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize)]
pub struct DailySpinRewardBucket {
    pub start: i32,
    pub end: i32,
    pub weight: u32,
}
#[derive(Clone, Debug, Deserialize)]
pub struct DailyTriviaQuestionConfig {
    pub question_id: u32,
    pub correct_answer_id: u32,
    pub incorrect_answer_ids: [u32; 3],
    #[serde(default)]
    pub sound_id: u32,
}
#[derive(Clone)]
struct Question {
    config: DailyTriviaQuestionConfig,
    answers: [u32; 4],
    correct_index: usize,
    selected: [bool; 4],
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Connecting,
    WaitingForStart,
    Ready,
    Spinning,
    Picking,
    Opening,
    NextQuestion,
    Answering,
    Over,
}
#[derive(Clone)]
pub struct DailyGame {
    config: FlashMinigameType,
    group: MinigameMatchmakingGroup,
    play_id: uuid::Uuid,
    history: Option<DailyStatus>,
    state: State,
    questions: Vec<Question>,
    question: usize,
    question_started: Option<Instant>,
    double: bool,
    score: i32,
    claimed: bool,

    pending: Option<Vec<String>>,
    pending_balance_synced: bool,
    reward_displayed: bool,
}
pub fn error(message: impl Into<String>) -> ProcessPacketError {
    ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, message.into())
}
pub fn is_daily(config: &super::minigame::MinigameType) -> bool {
    matches!(
        config,
        super::minigame::MinigameType::Flash {
            game_type: FlashMinigameType::DailySpin { .. }
                | FlashMinigameType::DailyHolocron
                | FlashMinigameType::DailyTrivia { .. },
            ..
        }
    )
}

pub fn validate(config: &FlashMinigameType) -> Result<(), String> {
    match config {
        FlashMinigameType::DailySpin { buckets } => {
            if buckets.is_empty()
                || buckets
                    .iter()
                    .any(|b| b.start < 0 || b.end <= b.start || b.end > 10_001)
                || WeightedAliasIndex::new(buckets.iter().map(|b| b.weight).collect()).is_err()
            {
                return Err("Invalid Daily Spin reward buckets".into());
            }
        }
        FlashMinigameType::DailyTrivia {
            questions_per_game,
            question_bank,
            score_per_question,
            score_per_bonus_second_remaining,
            bonus_seconds_per_question,
            bonus_timer_start_delay_seconds,
            consecutive_days_for_daily_double,
            ..
        } => {
            let maximum = (*score_per_question as i64
                + *score_per_bonus_second_remaining as i64
                    * (*bonus_seconds_per_question as i64
                        + *bonus_timer_start_delay_seconds as i64))
                * *questions_per_game as i64
                * 2;
            if *questions_per_game == 0
                || question_bank.len() < *questions_per_game as usize
                || *consecutive_days_for_daily_double == 0
                || *score_per_question < 0
                || *score_per_bonus_second_remaining < 0
                || maximum > 10_000
            {
                return Err("Invalid Daily Trivia scoring or question bank".into());
            }
        }
        _ => {}
    }
    Ok(())
}
pub fn load_status(sender: u32, server: &GameServer) -> Result<DailyStatus, ProcessPacketError> {
    let repo = server
        .player_repositories()
        .ok_or_else(|| error("Daily Games require the API"))?;
    crate::DB_RUNTIME
        .block_on(repo.minigame_scores.daily_status(sender))
        .map_err(|e| error(format!("[DAILY] Cannot load eligibility: {e}")))
}
pub fn daily_packets(status: &DailyStatus) -> Vec<Vec<u8>> {
    [
        (28000, 28001, "Daily Wheel"),
        (29000, 29001, "Daily Trivia"),
        (30000, 30001, "Daily Holocron"),
    ]
    .into_iter()
    .map(|(portal, stage, name)| {
        GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: AddDailyMinigame {
                initial_state: UpdateDailyMinigame {
                    guid: portal,
                    playthroughs_remaining: u32::from(!status.played(stage, status.reset_day)),
                    consecutive_playthroughs_remaining: 0,
                    seconds_until_next_playthrough: if status.played(stage, status.reset_day) {
                        status.seconds_until_reset
                    } else {
                        0
                    },
                    seconds_until_reset: status.seconds_until_reset,
                },
                minigame_name: name.into(),
                minigame_type: name.into(),
                multiplier: 1.0,
            },
        })
    })
    .collect()
}

pub fn update_packets(status: &DailyStatus) -> Vec<Vec<u8>> {
    [(28000, 28001), (29000, 29001), (30000, 30001)]
        .into_iter()
        .map(|(guid, stage)| {
            GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: UpdateDailyMinigame {
                    guid,
                    playthroughs_remaining: u32::from(!status.played(stage, status.reset_day)),
                    consecutive_playthroughs_remaining: 0,
                    seconds_until_next_playthrough: if status.played(stage, status.reset_day) {
                        status.seconds_until_reset
                    } else {
                        0
                    },
                    seconds_until_reset: status.seconds_until_reset,
                },
            })
        })
        .collect()
}

pub fn refresh_online(
    server: &GameServer,
    sent_days: &mut std::collections::BTreeMap<u32, i64>,
) -> Vec<Broadcast> {
    use super::{
        character::CharacterCategory, guid::GuidTableIndexer, lock_enforcer::CharacterLockRequest,
    };
    let day = (chrono::Utc::now().timestamp() - 28_800).div_euclid(86_400);
    let players: Vec<u32> = server.lock_enforcer().read_characters(|characters| {
        let players = characters
            .keys()
            .filter(|guid| {
                matches!(
                    characters.index1(*guid),
                    Some((CharacterCategory::PlayerReady, _, _))
                )
            })
            .map(|guid| guid as u32)
            .collect();
        CharacterLockRequest {
            read_guids: Vec::new(),
            write_guids: Vec::new(),
            character_consumer: move |_, _, _, _| players,
        }
    });
    sent_days.retain(|player, _| players.contains(player));
    let mut broadcasts = Vec::new();
    for player in players {
        if sent_days.get(&player) == Some(&day) {
            continue;
        }
        match load_status(player, server) {
            Ok(status) => {
                sent_days.insert(player, status.reset_day);
                broadcasts.push(Broadcast::Single(player, update_packets(&status)));
            }
            Err(e) => crate::info!("[DAILY] Reset refresh failed for {}: {}", player, e),
        }
    }
    broadcasts
}
impl DailyGame {
    pub fn new(config: FlashMinigameType, group: MinigameMatchmakingGroup) -> Self {
        Self {
            config,
            group,
            play_id: uuid::Uuid::new_v4(),
            history: None,
            state: State::Connecting,
            questions: Vec::new(),
            question: 0,
            question_started: None,
            double: false,
            score: 0,
            claimed: false,
            pending: None,
            pending_balance_synced: false,
            reward_displayed: false,
        }
    }
    fn connect(&mut self, history: DailyStatus) -> Result<Vec<String>, ProcessPacketError> {
        if self.state != State::Connecting {
            return Err(error("Daily game already connected"));
        }
        if history.played(self.group.stage_guid, history.reset_day) {
            return Err(error("This daily game has already been played today"));
        }
        let mut messages = match &self.config {
            FlashMinigameType::DailySpin { .. } => {
                self.state = State::WaitingForStart;
                vec![
                    "OnWheelDataMsg\t0\t0\t\t0\t0".into(),
                    "OnWheelUpdateMsg\t0\t1\t0\t0".into(),
                ]
            }
            FlashMinigameType::DailyHolocron => {
                self.state = State::Picking;
                let day = (history.reset_day + 4).rem_euclid(7);
                let week = history.week(self.group.stage_guid);
                let mut messages = vec![
                    "OnDailyBonusInfo\t50 50 50 50 50 50 50".into(),
                    "OnHolocronRewardInfo\t100 150 200 250 300 600".into(),
                ];
                for orb in 1..=4 {
                    let values = week
                        .map(|n| {
                            if n >= orb {
                                orb.to_string()
                            } else {
                                "0".into()
                            }
                        })
                        .join(" ");
                    messages.push(format!("OnCurrentWeekActivityInfo\t{values}\t{day}"));
                }
                messages
            }
            FlashMinigameType::DailyTrivia {
                questions_per_game,
                question_bank,
                consecutive_days_for_daily_double,
                bonus_seconds_per_question,
                score_per_bonus_second_remaining,
                ..
            } => {
                if *questions_per_game == 0
                    || question_bank.len() < *questions_per_game as usize
                    || *consecutive_days_for_daily_double == 0
                {
                    return Err(error("Invalid Daily Trivia configuration"));
                }
                self.double = (history.streak_before_today(self.group.stage_guid) + 1)
                    % consecutive_days_for_daily_double
                    == 0;
                let mut bank = question_bank.clone();
                bank.shuffle(&mut thread_rng());
                self.questions = bank
                    .into_iter()
                    .take(*questions_per_game as usize)
                    .map(|config| {
                        let original = [
                            config.correct_answer_id,
                            config.incorrect_answer_ids[0],
                            config.incorrect_answer_ids[1],
                            config.incorrect_answer_ids[2],
                        ];
                        let mut indices = [0, 1, 2, 3];
                        indices.shuffle(&mut thread_rng());
                        let correct_index = indices.iter().position(|i| *i == 0).unwrap();
                        Question {
                            config,
                            answers: indices.map(|i| original[i]),
                            correct_index,
                            selected: [false; 4],
                        }
                    })
                    .collect();
                self.state = State::NextQuestion;
                vec![format!("OnDailyTriviaGameData\t{bonus_seconds_per_question}\t{questions_per_game}\t{score_per_bonus_second_remaining}\t{}", self.double as u8)]
            }
            _ => return Err(error("Invalid daily game type")),
        };
        self.history = Some(history);
        messages.push("OnServerReadyMsg".into());
        Ok(messages)
    }
    fn process(
        &mut self,
        parts: &[&str],
        now: Instant,
    ) -> Result<(Vec<String>, bool), ProcessPacketError> {
        let command = parts.first().copied().unwrap_or("");
        match (&self.config, command) {
            (FlashMinigameType::DailySpin { .. }, "OnStartGameMsg" | "OnRequestNewQuestion")
                if self.state == State::WaitingForStart =>
            {
                self.state = State::Ready;
                Ok((vec![], false))
            }
            (FlashMinigameType::DailySpin { buckets }, "OnWheelSpinRequestMsg")
                if self.state == State::Ready && !self.claimed =>
            {
                let distribution =
                    WeightedAliasIndex::new(buckets.iter().map(|b| b.weight).collect())
                        .map_err(|_| error("Invalid Daily Spin weights"))?;
                let bucket = &buckets[distribution.sample(&mut thread_rng())];
                if bucket.start < 0 || bucket.end <= bucket.start || bucket.end > 10_001 {
                    return Err(error("Invalid Daily Spin reward range"));
                }
                self.score = thread_rng().gen_range(bucket.start..bucket.end);
                self.state = State::Spinning;
                self.claimed = true;
                Ok((vec![format!("OnSpinInfoMsg\t1\t{}", self.score)], true))
            }
            (FlashMinigameType::DailySpin { .. }, "OnWheelStopMsg")
                if self.state == State::Spinning =>
            {
                self.state = State::Over;
                Ok((
                    vec![
                        format!("OnRewardInfoMsg\t0\t0\t{}\t0\t0\t0", self.score),
                        "OnWheelUpdateMsg\t0\t0\t0\t0".into(),
                    ],
                    false,
                ))
            }
            (FlashMinigameType::DailySpin { .. }, "OnChangeWheelRequestMsg") => Ok((vec![], false)),
            (FlashMinigameType::DailyHolocron, "OnPickHolocronRequest")
                if self.state == State::Picking =>
            {
                let _index = parts
                    .get(1)
                    .ok_or_else(|| error("Missing holocron index"))?
                    .parse::<u8>()
                    .map_err(|_| error("Invalid holocron index"))?;
                if parts.len() != 2 {
                    return Err(error("Expected one holocron index"));
                }
                let side = thread_rng().gen_range(0..6);
                let double = thread_rng().gen_bool(0.25);
                let history = self
                    .history
                    .as_ref()
                    .ok_or_else(|| error("Daily game not connected"))?;
                let weekday = (history.reset_day + 4).rem_euclid(7) as usize;
                let bonus: i32 = history
                    .week(self.group.stage_guid)
                    .into_iter()
                    .take(weekday)
                    .map(|n| n as i32 * 50)
                    .sum();
                self.score =
                    [100, 150, 200, 250, 300, 600][side] * if double { 2 } else { 1 } + bonus;
                self.state = State::Opening;
                self.claimed = true;
                Ok((
                    vec![format!(
                        "OnHolocronSideToLandOnMsg\t{side}\t{}",
                        double as u8
                    )],
                    true,
                ))
            }
            (FlashMinigameType::DailyTrivia { .. }, "OnStartGameMsg") => Ok((vec![], false)),
            (
                FlashMinigameType::DailyTrivia {
                    score_per_question, ..
                },
                "OnRequestNewQuestion",
            ) if self.state == State::NextQuestion => {
                let q = &self.questions[self.question];
                self.question_started = Some(now);
                self.state = State::Answering;
                Ok((
                    vec![format!(
                        "OnDailyTriviaQuestionData\t{}^{}^{}^{}^{}^{}\t{}\t{}",
                        q.config.question_id,
                        q.answers[0],
                        q.answers[1],
                        q.answers[2],
                        q.answers[3],
                        q.config.sound_id,
                        score_per_question,
                        self.question + 1
                    )],
                    false,
                ))
            }
            (
                FlashMinigameType::DailyTrivia {
                    score_per_question,
                    bonus_seconds_per_question,
                    bonus_timer_start_delay_seconds,
                    score_per_bonus_second_remaining,
                    ..
                },
                "OnAnswerPicked",
            ) if self.state == State::Answering => {
                let answer = parts
                    .get(1)
                    .ok_or_else(|| error("Missing trivia answer"))?
                    .parse::<usize>()
                    .map_err(|_| error("Invalid trivia answer"))?;
                if answer >= 4 {
                    return Err(error("Trivia answer outside 0..4"));
                }
                if parts.len() != 2 {
                    return Err(error("Expected one trivia answer"));
                }
                let q = &mut self.questions[self.question];
                q.selected[answer] = true;
                let wrong = (0..4)
                    .filter(|i| *i != q.correct_index && q.selected[*i])
                    .count() as i32;
                let base = if wrong == 3 {
                    0
                } else {
                    score_per_question - score_per_question * wrong / 4
                };
                self.claimed = true;
                if answer == q.correct_index {

                    let elapsed = now.saturating_duration_since(self.question_started.unwrap());
                    let seconds = Duration::from_secs(
                        bonus_seconds_per_question.saturating_add(*bonus_timer_start_delay_seconds)
                            as u64,
                    )
                    .saturating_sub(elapsed)
                    .as_secs() as i32;
                    self.score += (base + seconds * score_per_bonus_second_remaining)
                        * if self.double { 2 } else { 1 };
                    self.question += 1;
                    self.state = if self.question == self.questions.len() {
                        State::Over
                    } else {
                        State::NextQuestion
                    };
                    Ok((
                        vec![format!(
                            "OnDailyTriviaPickedAnswerCorrect\t{base}\t{seconds}"
                        )],
                        true,
                    ))
                } else {
                    Ok((
                        vec![format!("OnDailyTriviaPickedAnswerWrong\t{base}")],
                        true,
                    ))
                }
            }
            (FlashMinigameType::DailyHolocron, "OnRewardRequest")
                if self.state == State::Opening =>
            {
                self.state = State::Over;
                Ok((vec![], false))
            }
            (FlashMinigameType::DailyTrivia { .. }, "OnRewardRequest")
                if self.state == State::Over =>
            {
                Ok((vec![], false))
            }

            (
                _,
                "FRServer_ScoreInfo"
                | "FRServer_GameWon"
                | "FRServer_GameLost"
                | "FRServer_StatUpdate",
            ) => Ok((vec![], false)),
            _ => Err(error(format!("Unexpected Daily Games message {command}"))),
        }
    }
    fn packets(&self, messages: Vec<String>) -> Vec<Vec<u8>> {
        messages
            .into_iter()
            .map(|payload| {
                GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: FlashPayload {
                        header: MinigameHeader {
                            stage_guid: self.group.stage_guid,
                            stage_group_guid: self.group.stage_group_guid,
                            sub_op_code: -1,
                        },
                        payload,
                    },
                })
            })
            .collect()
    }
    pub fn has_pending_reward(&self) -> bool {
        self.pending.is_some()
    }
}
pub fn handle(
    sender: u32,
    status: &mut MinigameStatus,
    credits: &mut u32,
    parts: &[&str],
    server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let MinigameTypeData::Daily { game } = &mut status.type_data else {
        return Err(error("Daily game state missing"));
    };
    if game.pending.is_none() {
        let messages = if parts.first() == Some(&"OnConnectMsg") {
            game.connect(load_status(sender, server)?)?
        } else {
            if game.history.is_none() {
                return Err(error("Daily game not connected"));
            }
            let today = (chrono::Utc::now().timestamp() - 28_800).div_euclid(86_400);
            if !game.claimed && game.history.as_ref().is_some_and(|h| h.reset_day != today) {
                let history = load_status(sender, server)?;
                if history.played(game.group.stage_guid, history.reset_day) {
                    return Err(error("This daily game has already been played today"));
                }
                if let FlashMinigameType::DailyTrivia {
                    consecutive_days_for_daily_double,
                    ..
                } = game.config
                {
                    game.double = (history.streak_before_today(game.group.stage_guid) + 1)
                        % consecutive_days_for_daily_double
                        == 0;
                }
                game.history = Some(history);
            }
            let (messages, persist) = game.process(parts, Instant::now())?;
            if persist {
                game.pending = Some(messages.clone());
                game.pending_balance_synced = false;
            }
            messages
        };
        if game.pending.is_none() {
            let mut packets = game.packets(messages);
            if matches!(parts.first(), Some(&"OnRewardRequest" | &"OnWheelStopMsg"))
                && !game.reward_displayed
            {
                packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UpdateCredits {
                        new_credits: *credits,
                    },
                }));
                game.reward_displayed = true;
            }
            return Ok(vec![Broadcast::Single(sender, packets)]);
        }
    }
    let repo = server
        .player_repositories()
        .ok_or_else(|| error("Daily Games require the API"))?;
    let history = game
        .history
        .as_mut()
        .ok_or_else(|| error("Daily history missing"))?;

    if !game.pending_balance_synced {
        let balance = i32::try_from(*credits).map_err(|_| error("Credits exceed SQL int"))?;
        crate::DB_RUNTIME
            .block_on(repo.player.update_credits(sender as u64, balance))
            .map_err(|e| error(format!("[DAILY] Could not sync wallet before claim: {e}")))?;
        game.pending_balance_synced = true;
    }
    let result = crate::DB_RUNTIME.block_on(repo.minigame_scores.daily_progress(
        sender,
        game.group.stage_guid,
        history.reset_day,
        game.play_id,
        game.score,
    ));
    let result = match result {
        Ok(result) => result,
        Err(crate::persistence::PersistenceError::Http { status: 409, .. }) => {

            game.pending = None;
            game.state = State::Over;
            return Err(error(
                "[DAILY] Claim rejected: already played, reset crossed, or wallet limit reached",
            ));
        }
        Err(e) => {
            return Err(error(format!(
                "[DAILY] Reward is pending; no success sent: {e}"
            )))
        }
    };
    let delta = (result.awarded_credits as u32)
        .checked_sub(status.awarded_credits)
        .ok_or_else(|| error("Daily receipt moved backwards"))?;
    *credits = credits
        .checked_add(delta)
        .filter(|c| *c <= i32::MAX as u32)
        .ok_or_else(|| error("Daily credit balance overflow"))?;
    status.awarded_credits = result.awarded_credits as u32;

    if result.credits != *credits as i32 {
        crate::DB_RUNTIME
            .block_on(repo.player.update_credits(sender as u64, *credits as i32))
            .map_err(|e| error(format!("[DAILY] Wallet reconciliation is pending: {e}")))?;
    }
    status.total_score = game.score;
    status.game_won = true;
    status.score_entries = vec![ScoreEntry {
        entry_text: "".into(),
        icon_set_id: 0,
        score_type: ScoreType::Total,
        score_count: game.score,
        score_max: 0,
        score_points: 0,
    }];
    if !history.played(game.group.stage_guid, history.reset_day) {
        history.claims.push(
            crate::database::repositories::player_minigame_scores::DailyClaim {
                stage_guid: game.group.stage_guid,
                reset_day: history.reset_day,
            },
        );
    }
    let mut packets = update_packets(history);
    let messages = game.pending.take().unwrap();
    packets.extend(game.packets(messages));

    Ok(vec![Broadcast::Single(sender, packets)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::repositories::player_minigame_scores::DailyClaim;

    fn history(stage: i32, days: &[i64]) -> DailyStatus {
        DailyStatus {
            reset_day: 10,
            seconds_until_reset: 100,
            claims: days
                .iter()
                .map(|d| DailyClaim {
                    stage_guid: stage,
                    reset_day: *d,
                })
                .collect(),
        }
    }
    fn game(config: FlashMinigameType, stage: i32) -> DailyGame {
        DailyGame::new(
            config,
            MinigameMatchmakingGroup {
                stage_guid: stage,
                stage_group_guid: 17,
                owner_guid: 1,
                creation_time: Instant::now(),
            },
        )
    }
    fn trivia() -> DailyGame {
        game(
            FlashMinigameType::DailyTrivia {
                questions_per_game: 1,
                score_per_question: 100,
                bonus_timer_start_delay_seconds: 1,
                bonus_seconds_per_question: 30,
                score_per_bonus_second_remaining: 1,
                consecutive_days_for_daily_double: 5,
                question_bank: vec![DailyTriviaQuestionConfig {
                    question_id: 900,
                    correct_answer_id: 43210,
                    incorrect_answer_ids: [101, 102, 103],
                    sound_id: 0,
                }],
            },
            29001,
        )
    }
    #[test]
    fn spin_is_exclusive_and_cannot_be_replayed_or_forged() {
        let mut g = game(
            FlashMinigameType::DailySpin {
                buckets: vec![DailySpinRewardBucket {
                    start: 50,
                    end: 51,
                    weight: 1,
                }],
            },
            28001,
        );
        g.connect(history(28001, &[])).unwrap();
        let now = Instant::now();
        assert!(g.process(&["OnWheelSpinRequestMsg"], now).is_err());
        g.process(&["OnStartGameMsg", "0"], now).unwrap();
        let (messages, persist) = g.process(&["OnWheelSpinRequestMsg"], now).unwrap();
        assert!(persist);
        assert_eq!(messages, ["OnSpinInfoMsg\t1\t50"]);
        assert!(g.process(&["OnWheelSpinRequestMsg"], now).is_err());
        g.process(&["FRServer_GameWon", "999999"], now).unwrap();
        assert_eq!(g.score, 50);
        assert!(g
            .process(&["FRServer_EndRoundNoValidation", "999999"], now)
            .is_err());
        g.process(&["OnWheelStopMsg"], now).unwrap();
        assert!(g.process(&["OnWheelStopMsg"], now).is_err());
    }
    #[test]
    fn trivia_uses_localized_ids_unique_wrong_answers_and_server_time() {
        let mut g = trivia();
        let connect = g.connect(history(29001, &[6, 7, 8, 9])).unwrap();
        assert_eq!(connect[0], "OnDailyTriviaGameData\t30\t1\t1\t1");
        let now = Instant::now();
        let messages = g.process(&["OnRequestNewQuestion"], now).unwrap().0;
        assert!(messages[0].contains("43210"));
        assert!(g.process(&["OnRequestNewQuestion"], now).is_err());
        assert!(g.process(&["OnAnswerPicked", "4"], now).is_err());
        let correct = g.questions[0].correct_index;
        let wrong = ((correct + 1) % 4).to_string();
        for _ in 0..2 {
            assert_eq!(
                g.process(&["OnAnswerPicked", &wrong], now).unwrap().0,
                ["OnDailyTriviaPickedAnswerWrong\t75"]
            );
        }
        assert!(g.claimed);
        assert_eq!(g.score, 0);
        let response = g
            .process(
                &["OnAnswerPicked", &correct.to_string()],
                now + Duration::from_secs(11),
            )
            .unwrap();
        assert_eq!(response.0, ["OnDailyTriviaPickedAnswerCorrect\t75\t20"]);
        assert_eq!(g.score, 190);
        assert!(g
            .process(&["OnAnswerPicked", &correct.to_string()], now)
            .is_err());
        g.process(&["OnRewardRequest"], now).unwrap();
        assert_eq!(g.score, 190);
    }
    #[test]
    fn daily_history_does_not_accumulate_and_week_starts_sunday() {
        let h = history(30001, &[6, 7, 9]);
        assert_eq!(h.streak_before_today(30001), 1);
        assert_eq!(h.week(30001), [0; 7]);
        assert!(!h.played(30001, 10));
        let mut g = game(FlashMinigameType::DailyHolocron, 30001);
        assert!(g.connect(history(30001, &[10])).is_err());
        assert!(g.connect(history(28001, &[10])).is_ok());
    }
    #[test]
    fn holocron_rewards_match_faces_and_prior_days_only() {
        for _ in 0..64 {
            let mut g = game(FlashMinigameType::DailyHolocron, 30001);
            let mut h = history(30001, &[10, 11]);
            h.reset_day = 12;
            g.connect(h).unwrap();
            g.process(&["OnPickHolocronRequest", "1"], Instant::now())
                .unwrap();
            assert!([100, 150, 200, 250, 300, 600, 400, 500, 1200].contains(&(g.score - 100)));
            assert!(g
                .process(&["OnPickHolocronRequest", "1"], Instant::now())
                .is_err());
        }
    }
    #[test]
    fn actual_daily_configuration_loads_all_three_games() {
        let configs = super::super::minigame::load_all_minigames(std::path::Path::new("config"))
            .unwrap_or_else(|_| panic!("Current minigame config must load"));
        let stages: Vec<_> = configs
            .stage_configs()
            .filter(|s| is_daily(s.stage_config.minigame_type()))
            .map(|s| s.stage_config.guid())
            .collect();
        assert_eq!(stages.len(), 3);
        for stage in [28001, 29001, 30001] {
            assert!(stages.contains(&stage));
        }
    }
    #[test]
    fn daily_launch_destinations_match_rocket_rescue_and_exist() {
        let config_dir = std::path::Path::new("config");
        let configs = super::super::minigame::load_all_minigames(config_dir)
            .unwrap_or_else(|_| panic!("Current minigame config must load"));
        let (zones, _, _) = super::super::zone::load_zones(config_dir)
            .unwrap_or_else(|_| panic!("Current zone config must load"));
        let rocket = configs
            .stage_configs()
            .find(|s| s.stage_config.guid() == 12001)
            .unwrap();
        let launch_zone = rocket.stage_config.zone_template_guid();
        assert_eq!(launch_zone, 200);
        let zone = zones
            .get(&launch_zone)
            .expect("Rocket Rescue's launch zone must exist");
        assert!(zone.is_minigame);
        for (stage_id, swf) in [
            (28001, "DailyWheel.swf"),
            (29001, "DailyTrivia.swf"),
            (30001, "DailyHolocron.swf"),
        ] {
            let stage = configs
                .stage_configs()
                .find(|s| s.stage_config.guid() == stage_id)
                .unwrap();
            assert_eq!(
                stage.stage_config.zone_template_guid(),
                launch_zone,
                "Daily stage {stage_id} must use CWA's existing Flash launch zone"
            );
            assert_eq!(stage.stage_config.max_players(), 1);
            let super::super::minigame::MinigameType::Flash { game_swf_name, .. } =
                stage.stage_config.minigame_type()
            else {
                panic!("Daily stage {stage_id} must launch a Flash game");
            };
            assert_eq!(game_swf_name, swf);
            let runtime = MinigameTypeData::from_minigame_type(
                stage.stage_config.minigame_type(),
                1,
                MinigameMatchmakingGroup {
                    stage_guid: stage_id,
                    stage_group_guid: stage.stage_group_guid,
                    owner_guid: 1,
                    creation_time: Instant::now(),
                },
            );
            assert!(matches!(runtime, MinigameTypeData::Daily { .. }));
        }
    }
    #[test]
    fn daily_packet_matches_client_header_and_field_widths() {
        let packet = GamePacket::serialize(&AddDailyMinigame {
            initial_state: UpdateDailyMinigame {
                guid: 28000,
                playthroughs_remaining: 1,
                consecutive_playthroughs_remaining: 0,
                seconds_until_next_playthrough: 0,
                seconds_until_reset: 0,
            },
            minigame_name: "Daily Wheel".into(),
            minigame_type: "Daily Wheel".into(),
            multiplier: 1.0,
        });
        assert_eq!(&packet[..3], &[0x8e, 0, 1]);
        assert_eq!(packet.len(), 3 + 20 + 4 + 11 + 4 + 11 + 4);
        assert_eq!(&packet[3..7], &28000u32.to_le_bytes());
        assert_eq!(&packet[23..27], &11u32.to_le_bytes());
    }
}
