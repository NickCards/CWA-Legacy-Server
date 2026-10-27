pub mod customizations;
pub mod card_assault;
pub mod item_categories;
pub mod item_classes;
pub mod items;
pub mod mounts;

pub mod house_fixtures;
pub mod marketplace;
pub mod marketplace_billboards;
pub mod marketplace_categories;
pub mod marketplace_item_groups;
pub mod npcs;
pub mod pets;
pub mod sales;

pub mod player;
pub mod player_appearance;
pub mod player_inventory;
pub mod player_location;
pub mod player_session;

pub mod player_battle_class_items;
pub mod player_battle_classes;
pub mod player_friends;
pub mod player_house_fixtures;
pub mod player_houses;
pub mod player_minigame_scores;
pub mod player_social_profile;

pub use customizations::CustomizationsRepository;
pub use house_fixtures::{HouseFixtureRow, HouseFixturesRepository};
pub use item_categories::ItemCategoriesRepository;
pub use item_classes::ItemClassesRepository;
pub use items::ItemsRepository;
pub use marketplace::{MarketplaceListing, MarketplaceRepository, MarketplaceTarget};
pub use marketplace_billboards::{
    MarketplaceBillboardPanelRow, MarketplaceBillboardRow, MarketplaceBillboardsRepository,
};
pub use marketplace_categories::{
    MarketplaceCategoriesRepository, MarketplaceCategoryGroupRow, MarketplaceCategoryRow,
};
pub use marketplace_item_groups::{
    MarketplaceItemGroupMemberRow, MarketplaceItemGroupRow, MarketplaceItemGroupsRepository,
};
pub use mounts::MountsRepository;
pub use npcs::{NpcSpawnPointRow, NpcTemplateRow, NpcsRepository};
pub use pets::{PetConfigRow, PetsRepository};
pub use sales::{SaleEntry, SalesRepository};

pub use player::{PlayerData, PlayerRepository};
pub use player_appearance::{PlayerAppearanceData, PlayerAppearanceRepository};
pub use player_battle_class_items::{PlayerBattleClassItemData, PlayerBattleClassItemsRepository};
pub use player_battle_classes::PlayerBattleClassesRepository;
pub use player_friends::{AddFriendResult, FriendEntry, PlayerFriendsRepository};
pub use player_house_fixtures::{PlayerHouseFixtureData, PlayerHouseFixturesRepository};
pub use player_houses::{PlayerHouseRow, PlayerHousesRepository};
pub use player_inventory::{PlayerInventoryData, PlayerInventoryRepository};
pub use player_location::{PlayerLocationData, PlayerLocationRepository};
pub use player_minigame_scores::{
    LeaderboardEntry, PlayerMinigameScoreData, PlayerMinigameScoresRepository, UpsertScoreResult,
};
pub use player_session::PlayerSessionRepository;
pub use player_social_profile::{PlayerSocialProfileData, PlayerSocialProfileRepository};

use crate::persistence::{ApiClient, PersistenceError};

pub struct PlayerRepositories {
    pub card_assault: card_assault::CardAssaultRepository,
    pub player: PlayerRepository,
    pub session: PlayerSessionRepository,
    pub appearance: PlayerAppearanceRepository,
    pub location: PlayerLocationRepository,
    pub inventory: PlayerInventoryRepository,
    pub battle_class_items: PlayerBattleClassItemsRepository,
    pub battle_classes: PlayerBattleClassesRepository,
    pub friends: PlayerFriendsRepository,
    pub social_profile: PlayerSocialProfileRepository,

    pub minigame_scores: PlayerMinigameScoresRepository,
    pub house_fixtures: PlayerHouseFixturesRepository,
    pub houses: PlayerHousesRepository,
}

impl PlayerRepositories {
    pub fn new(api: ApiClient) -> Self {
        Self {
            card_assault: card_assault::CardAssaultRepository::new(api.clone()),
            player: PlayerRepository::new(api.clone()),
            session: PlayerSessionRepository::new(api.clone()),
            appearance: PlayerAppearanceRepository::new(api.clone()),
            location: PlayerLocationRepository::new(api.clone()),
            inventory: PlayerInventoryRepository::new(api.clone()),
            battle_class_items: PlayerBattleClassItemsRepository::new(api.clone()),
            battle_classes: PlayerBattleClassesRepository::new(api.clone()),
            friends: PlayerFriendsRepository::new(api.clone()),
            social_profile: PlayerSocialProfileRepository::new(api.clone()),
            minigame_scores: PlayerMinigameScoresRepository::new(api.clone()),
            house_fixtures: PlayerHouseFixturesRepository::new(api.clone()),
            houses: PlayerHousesRepository::new(api),
        }
    }

    pub async fn load_complete_player_data(
        &self,
        player_guid: u64,
    ) -> Result<Option<CompletePlayerData>, PersistenceError> {
        let player_data = self.player.get_by_guid(player_guid).await?;
        if player_data.is_none() {
            return Ok(None);
        }

        let player_data = player_data.unwrap();
        let appearance_data = self.appearance.get_by_player_guid(player_guid).await?;
        let location_data = self.location.get_by_player_guid(player_guid).await?;

        Ok(Some(CompletePlayerData {
            player: player_data,
            appearance: appearance_data,
            location: location_data,
        }))
    }

    pub async fn create_complete_player(
        &self,
        complete_data: &CompletePlayerData,
    ) -> Result<(), PersistenceError> {
        self.player.create(&complete_data.player).await?;

        if let Some(appearance) = &complete_data.appearance {
            self.appearance.create(appearance).await?;
        }

        if let Some(location) = &complete_data.location {
            self.location.create(location).await?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CompletePlayerData {
    pub player: PlayerData,
    pub appearance: Option<PlayerAppearanceData>,
    pub location: Option<PlayerLocationData>,
}
