use std::time::Instant;

use rand::{thread_rng, Rng};
use rand_distr::{Distribution, WeightedAliasIndex};
use serde::Deserialize;

use crate::game_server::{
    packets::{
        minigame::{MinigameHeader, ScoreEntry, ScoreType},
        tunnel::TunneledPacket,
        GamePacket,
    },
    Broadcast, ProcessPacketError,
};

use super::{
    character::{MinigameMatchmakingGroup, MinigameStatus},
    minigame::MinigameRemovePlayerResult,
};

#[derive(Clone, Debug, Deserialize)]
pub struct DailySpinRewardBucket {
    #[serde(alias = "credits")]
    pub start: i32,

    #[serde(default)]
    pub end: Option<i32>,

    #[serde(default)]
    pub name_id: u32,

    #[serde(default)]
    pub icon_id: u32,

    #[serde(default = "default_bucket_weight")]
    pub weight: u8,
}

impl DailySpinRewardBucket {
    pub fn get_credits(&self) -> i32 {
        match self.end {
            Some(end) if end > self.start => {
                use rand::Rng;
                rand::thread_rng().gen_range(self.start..=end)
            }
            _ => self.start,
        }
    }
}

fn default_bucket_weight() -> u8 {
    1
}

#[derive(Clone, Debug, Deserialize)]
pub struct DailyTriviaQuestionConfig {
    pub question_id: u32,

    #[serde(alias = "correct_answer_id")]
    pub correct_answer_index: u32,
    #[serde(default = "default_answer_count")]
    pub answer_count: u8,
}

fn default_answer_count() -> u8 {
    4
}

#[derive(Clone, Debug)]
pub struct DailySpinGame {
    pub player: u32,
    pub buckets: Vec<DailySpinRewardBucket>,
    bucket_distribution: WeightedAliasIndex<u8>,
    pub group: MinigameMatchmakingGroup,
    pub spun: bool,
    pub won_credits: i32,
}

impl DailySpinGame {
    pub fn new(
        player: u32,
        buckets: Vec<DailySpinRewardBucket>,
        group: MinigameMatchmakingGroup,
    ) -> Self {
        let bucket_distribution =
            WeightedAliasIndex::new(buckets.iter().map(|bucket| bucket.weight).collect())
                .expect("Couldn't create weighted alias index for daily spin buckets");

        DailySpinGame {
            player,
            buckets,
            bucket_distribution,
            group,
            spun: false,
            won_credits: 0,
        }
    }

    pub fn spin(&mut self) -> Result<(u32, i32), ProcessPacketError> {
        if self.spun {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                "Already spun the wheel".to_string(),
            ));
        }

        self.spun = true;
        let bucket_index = self.bucket_distribution.sample(&mut thread_rng());
        let bucket = &self.buckets[bucket_index];
        self.won_credits = bucket.get_credits();

        Ok((bucket_index as u32, self.won_credits))
    }

    pub fn remove_player(
        &self,
        player: u32,
        minigame_status: &mut MinigameStatus,
    ) -> Result<MinigameRemovePlayerResult, ProcessPacketError> {
        if player != self.player {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                format!("Player {player} is not in this Daily Spin game"),
            ));
        }

        minigame_status.total_score = self.won_credits.max(0);
        minigame_status.game_won = self.won_credits > 0;
        minigame_status.score_entries.push(ScoreEntry {
            entry_text: "".to_string(),
            icon_set_id: 0,
            score_type: ScoreType::Total,
            score_count: minigame_status.total_score,
            score_max: 0,
            score_points: 0,
        });

        Ok(MinigameRemovePlayerResult {
            broadcasts: Vec::new(),
            characters_to_remove: Vec::new(),
            end_game_for_all: true,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DailyHolocronGame {
    pub player: u32,
    pub group: MinigameMatchmakingGroup,
    pub selected: bool,
    pub won_credits: i32,
}

impl DailyHolocronGame {
    pub fn new(player: u32, group: MinigameMatchmakingGroup) -> Self {
        DailyHolocronGame {
            player,
            group,
            selected: false,
            won_credits: 0,
        }
    }

    pub fn select_holocron(&mut self, _holocron_index: u32) -> Result<i32, ProcessPacketError> {
        if self.selected {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                "Already selected a holocron".to_string(),
            ));
        }

        self.selected = true;

        self.won_credits = thread_rng().gen_range(50..=200);
        Ok(self.won_credits)
    }

    pub fn remove_player(
        &self,
        player: u32,
        minigame_status: &mut MinigameStatus,
    ) -> Result<MinigameRemovePlayerResult, ProcessPacketError> {
        if player != self.player {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                format!("Player {player} is not in this Daily Holocron game"),
            ));
        }

        minigame_status.total_score = self.won_credits.max(0);
        minigame_status.game_won = self.won_credits > 0;
        minigame_status.score_entries.push(ScoreEntry {
            entry_text: "".to_string(),
            icon_set_id: 0,
            score_type: ScoreType::Total,
            score_count: minigame_status.total_score,
            score_max: 0,
            score_points: 0,
        });

        Ok(MinigameRemovePlayerResult {
            broadcasts: Vec::new(),
            characters_to_remove: Vec::new(),
            end_game_for_all: true,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DailyTriviaGame {
    pub player: u32,
    pub group: MinigameMatchmakingGroup,
    pub questions_per_game: u8,
    pub score_per_question: i32,
    pub bonus_timer_start_delay_seconds: u16,
    pub bonus_seconds_per_question: u16,
    pub score_per_bonus_second_remaining: i32,
    pub consecutive_days_for_daily_double: u32,
    pub question_bank: Vec<DailyTriviaQuestionConfig>,
    pub current_question_index: usize,
    pub questions_asked: Vec<usize>,
    pub correct_answers: u32,
    pub total_score: i32,
}

impl DailyTriviaGame {
    pub fn new(
        player: u32,
        group: MinigameMatchmakingGroup,
        questions_per_game: u8,
        score_per_question: i32,
        bonus_timer_start_delay_seconds: u16,
        bonus_seconds_per_question: u16,
        score_per_bonus_second_remaining: i32,
        consecutive_days_for_daily_double: u32,
        question_bank: Vec<DailyTriviaQuestionConfig>,
    ) -> Self {
        DailyTriviaGame {
            player,
            group,
            questions_per_game,
            score_per_question,
            bonus_timer_start_delay_seconds,
            bonus_seconds_per_question,
            score_per_bonus_second_remaining,
            consecutive_days_for_daily_double,
            question_bank,
            current_question_index: 0,
            questions_asked: Vec::new(),
            correct_answers: 0,
            total_score: 0,
        }
    }

    pub fn answer_question(&mut self, answer_index: u8) -> Result<(bool, i32), ProcessPacketError> {
        if self.current_question_index >= self.questions_asked.len() {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                "No question to answer".to_string(),
            ));
        }

        let question_bank_index = self.questions_asked[self.current_question_index];
        let question = &self.question_bank[question_bank_index];
        let correct = (answer_index as u32) == question.correct_answer_index;

        if correct {
            self.correct_answers += 1;
            self.total_score += self.score_per_question;
        }

        self.current_question_index += 1;

        Ok((correct, self.total_score))
    }

    pub fn get_next_question(&mut self) -> Option<&DailyTriviaQuestionConfig> {
        if self.questions_asked.len() >= self.questions_per_game as usize {
            return None;
        }

        let available_indices: Vec<usize> = (0..self.question_bank.len())
            .filter(|i| !self.questions_asked.contains(i))
            .collect();

        if available_indices.is_empty() {
            return None;
        }

        let selected_index = available_indices[thread_rng().gen_range(0..available_indices.len())];
        self.questions_asked.push(selected_index);

        Some(&self.question_bank[selected_index])
    }

    pub fn remove_player(
        &self,
        player: u32,
        minigame_status: &mut MinigameStatus,
    ) -> Result<MinigameRemovePlayerResult, ProcessPacketError> {
        if player != self.player {
            return Err(ProcessPacketError::new(
                crate::game_server::ProcessPacketErrorType::ConstraintViolated,
                format!("Player {player} is not in this Daily Trivia game"),
            ));
        }

        minigame_status.total_score = self.total_score.max(0);
        minigame_status.game_won = self.correct_answers > 0;

        minigame_status.score_entries.push(ScoreEntry {
            entry_text: "dt_correctAnswers".to_string(),
            icon_set_id: 0,
            score_type: ScoreType::Counter,
            score_count: self.correct_answers as i32,
            score_max: self.questions_per_game as i32,
            score_points: 0,
        });

        minigame_status.score_entries.push(ScoreEntry {
            entry_text: "".to_string(),
            icon_set_id: 0,
            score_type: ScoreType::Total,
            score_count: minigame_status.total_score,
            score_max: 0,
            score_points: 0,
        });

        Ok(MinigameRemovePlayerResult {
            broadcasts: Vec::new(),
            characters_to_remove: Vec::new(),
            end_game_for_all: true,
        })
    }
}
