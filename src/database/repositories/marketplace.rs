use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarketplaceTarget {
    Item(u32),
    ItemGroup(u32),
    Mount(u32),
    Pet(u32),
    HouseFixture(u32),
    Customization(u32),
}

impl MarketplaceTarget {
    pub fn guid(&self) -> u32 {
        match *self {
            MarketplaceTarget::Item(g)
            | MarketplaceTarget::ItemGroup(g)
            | MarketplaceTarget::Mount(g)
            | MarketplaceTarget::Pet(g)
            | MarketplaceTarget::HouseFixture(g)
            | MarketplaceTarget::Customization(g) => g,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MarketplaceListing {
    pub listing_id: i32,
    pub target: MarketplaceTarget,
    pub store_category_guid: i32,
    pub store_category_group_guid: Option<i32>,
    pub price: u32,
    pub on_sale: bool,
    pub sale_price: Option<u32>,
    pub is_featured: bool,
    pub is_new: bool,
    pub is_visible: bool,
    pub sort_order: i32,
}

impl MarketplaceListing {
    pub fn effective_price(&self) -> u32 {
        if self.on_sale {
            self.sale_price.unwrap_or(self.price)
        } else {
            self.price
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct MarketplaceListingDto {
    listing_id: i32,
    item_guid: Option<u32>,
    item_group_guid: Option<u32>,
    mount_guid: Option<u32>,
    pet_guid: Option<u32>,
    house_fixture_guid: Option<u32>,
    customization_guid: Option<u32>,
    store_category_guid: i32,
    store_category_group_guid: Option<i32>,
    price: u32,
    on_sale: bool,
    sale_price: Option<u32>,
    is_featured: bool,
    is_new: bool,
    is_visible: bool,
    sort_order: i32,
}

fn dto_to_listing(dto: MarketplaceListingDto) -> Option<MarketplaceListing> {
    let target = if let Some(g) = dto.item_guid {
        MarketplaceTarget::Item(g)
    } else if let Some(g) = dto.item_group_guid {
        MarketplaceTarget::ItemGroup(g)
    } else if let Some(g) = dto.mount_guid {
        MarketplaceTarget::Mount(g)
    } else if let Some(g) = dto.pet_guid {
        MarketplaceTarget::Pet(g)
    } else if let Some(g) = dto.house_fixture_guid {
        MarketplaceTarget::HouseFixture(g)
    } else if let Some(g) = dto.customization_guid {
        MarketplaceTarget::Customization(g)
    } else {
        return None;
    };

    Some(MarketplaceListing {
        listing_id: dto.listing_id,
        target,
        store_category_guid: dto.store_category_guid,
        store_category_group_guid: dto.store_category_group_guid,
        price: dto.price,
        on_sale: dto.on_sale,
        sale_price: dto.sale_price,
        is_featured: dto.is_featured,
        is_new: dto.is_new,
        is_visible: dto.is_visible,
        sort_order: dto.sort_order,
    })
}

pub struct MarketplaceRepository {
    api: ApiClient,
}

impl MarketplaceRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<MarketplaceListing>, PersistenceError> {
        let dtos: Vec<MarketplaceListingDto> = self
            .api
            .get_opt("/v1/marketplace/listings")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().filter_map(dto_to_listing).collect())
    }

    pub async fn fetch_visible(&self) -> Result<Vec<MarketplaceListing>, PersistenceError> {
        let dtos: Vec<MarketplaceListingDto> = self
            .api
            .get_opt("/v1/marketplace/listings/visible")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().filter_map(dto_to_listing).collect())
    }

    pub async fn fetch_by_listing_id(
        &self,
        listing_id: i32,
    ) -> Result<Option<MarketplaceListing>, PersistenceError> {
        let dto: Option<MarketplaceListingDto> = self
            .api
            .get_opt(&format!("/v1/marketplace/listings/{}", listing_id))
            .await?;
        Ok(dto.and_then(dto_to_listing))
    }

    pub async fn update_price(
        &self,
        listing_id: i32,
        new_price: u32,
        updated_by: Option<&str>,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/marketplace/listings/{}/price", listing_id),
                &serde_json::json!({ "price": new_price, "updated_by": updated_by }),
            )
            .await
    }
}
