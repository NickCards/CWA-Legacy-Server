use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProfileConfig {
    pub social_profile_options: SocialProfileOptions,
    pub achievement_categories: Vec<AchievementCategory>,
    pub character_stat_definitions: Vec<CharacterStatDefinition>,
    pub default_social_profile: DefaultSocialProfile,
    pub sample_achievements: Vec<SampleAchievement>,
    pub sample_character_stats: Vec<SampleCharacterStat>,
    pub sample_minigame_scores: Vec<MinigameScore>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SocialProfileOptions {
    pub hobbies: Vec<SocialProfileOption>,
    pub quotes: Vec<SocialProfileOption>,
    pub heroes: Vec<SocialProfileOption>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SocialProfileOption {
    pub id: u32,
    pub type_name_id: u32,
    pub type_name: String,
    pub name_id: u32,
    pub icon_id: u32,
    #[serde(default)]
    pub character_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AchievementCategory {
    pub id: u32,
    pub parent_category_id: u32,
    pub name_id: u32,
    pub description_id: u32,
    pub image_set_id: u32,
    pub image_tint_id: u32,
    #[serde(rename = "type")]
    pub type_field: u32,
    pub type_data_id: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CharacterStatDefinition {
    pub id: u32,
    pub name_id: u32,
    pub image_id: u32,
    pub description_id: u32,
    pub description: String,
    pub category: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DefaultSocialProfile {
    pub selected_hero_id: u32,
    pub selected_quote_id: u32,
    pub selected_hobby_id: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SampleAchievement {
    pub achievement_id: u32,
    pub category_id: u32,
    pub name_id: u32,
    pub description_id: u32,
    pub progress_current: u32,
    pub progress_total: u32,
    pub is_completed: bool,
    pub earned_date: u64,
    pub point_value: u32,
    pub icon_id: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SampleCharacterStat {
    pub stat_id: u32,
    pub stat_value: f32,
    pub category: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MinigameScore {
    pub stage_guid: u32,
    pub high_score: u32,
    pub rank_position: u32,
    pub total_play_time: u32,
    pub times_played: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LikeType {
    Hero,
    Quote,
    Hobby,
}

impl LikeType {
    pub fn type_name(self) -> &'static str {
        match self {
            LikeType::Hero => "Hero",
            LikeType::Quote => "Quote",
            LikeType::Hobby => "Hobby",
        }
    }
}

impl ProfileConfig {
    pub async fn from_api(api: &ApiClient) -> Result<Self, PersistenceError> {
        Ok(api
            .get_opt::<Self>("/v1/profile-config")
            .await?
            .unwrap_or_default())
    }

    pub fn build_unknown18_payload(&self) -> Vec<u32> {
        let mut data = Vec::new();
        for s in &self.sample_minigame_scores {
            data.push(s.stage_guid);
            data.push(s.high_score);
            data.push(s.rank_position);
            data.push(s.total_play_time);
            data.push(s.times_played);
        }
        data
    }

    pub fn lookup_like_type(&self, like_id: u32) -> Option<LikeType> {
        if self
            .social_profile_options
            .heroes
            .iter()
            .any(|h| h.id == like_id)
        {
            return Some(LikeType::Hero);
        }
        if self
            .social_profile_options
            .quotes
            .iter()
            .any(|q| q.id == like_id)
        {
            return Some(LikeType::Quote);
        }
        if self
            .social_profile_options
            .hobbies
            .iter()
            .any(|h| h.id == like_id)
        {
            return Some(LikeType::Hobby);
        }
        None
    }

    pub fn get_hero_name(&self, hero_id: u32) -> String {
        crate::debug!("Looking for hero with ID: {}", hero_id);

        if let Some(first_hero) = self.social_profile_options.heroes.first() {
            crate::debug!(
                "First hero DEBUG: id={}, character_name='{}'",
                first_hero.id,
                first_hero.character_name
            );
        }

        if let Some(hero) = self
            .social_profile_options
            .heroes
            .iter()
            .find(|h| h.id == hero_id)
        {
            crate::debug!(
                "Found hero: id={}, character_name='{}'",
                hero.id,
                hero.character_name
            );
            if hero.character_name.is_empty() {
                crate::debug!("  character_name is EMPTY for hero ID {}", hero_id);

                format!("Hero {} (name_id: {})", hero_id, hero.name_id)
            } else {
                crate::debug!(" character_name found: '{}'", hero.character_name);
                hero.character_name.clone()
            }
        } else {
            crate::debug!(" Hero with ID {} not found in heroes list", hero_id);
            format!("Hero {}", hero_id)
        }
    }

    pub fn get_quote_text(&self, quote_id: u32) -> String {
        self.social_profile_options
            .quotes
            .iter()
            .find(|quote| quote.id == quote_id)
            .map(|quote| {
                if quote.character_name.is_empty() {
                    format!("Quote {}", quote.id)
                } else {
                    format!("Quote {}: {}", quote.id, quote.character_name)
                }
            })
            .unwrap_or_else(|| format!("Quote {}", quote_id))
    }

    pub fn get_hobby_name(&self, hobby_id: u32) -> String {
        self.social_profile_options
            .hobbies
            .iter()
            .find(|hobby| hobby.id == hobby_id)
            .map(|hobby| {
                if hobby.character_name.is_empty() {
                    format!("Hobby {}", hobby.id)
                } else {
                    hobby.character_name.clone()
                }
            })
            .unwrap_or_else(|| format!("Hobby {}", hobby_id))
    }

    pub fn get_default_hero(&self) -> Option<&SocialProfileOption> {
        let default_id = self.default_social_profile.selected_hero_id;
        self.social_profile_options
            .heroes
            .iter()
            .find(|h| h.id == default_id)
    }

    pub fn get_default_quote(&self) -> Option<&SocialProfileOption> {
        let default_id = self.default_social_profile.selected_quote_id;
        self.social_profile_options
            .quotes
            .iter()
            .find(|q| q.id == default_id)
    }

    pub fn get_default_hobby(&self) -> Option<&SocialProfileOption> {
        let default_id = self.default_social_profile.selected_hobby_id;
        self.social_profile_options
            .hobbies
            .iter()
            .find(|h| h.id == default_id)
    }
}
