

use crate::{
    database::repositories::card_assault::PACK_ITEM_IDS,
    game_server::{
        handlers::{
            character::CharacterType, lock_enforcer::CharacterLockRequest,
        },
        packets::{
            client_update::{AddItems, AddItemsData, ItemDelete},
            item::{Item, MarketData},
            tunnel::TunneledPacket,
            GamePacket,
        },
        Broadcast, GameServer,
    },
};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const MAX_READS: usize = 4;
#[derive(Default)]
struct RefreshQueue {
    revision: u64,
    dirty: BTreeMap<u64, (u64, Instant)>,
    in_flight: BTreeMap<u64, u64>,
}
impl RefreshQueue {
    fn changed(&mut self, guid: u64, now: Instant) {
        self.revision += 1;
        self.dirty.insert(guid, (self.revision, now));
    }
    fn reserve(&mut self, now: Instant) -> Vec<(u64,u64)> {
        let mut due: Vec<_> = self.dirty.iter()
            .filter(|(id,(_,at))| *at <= now && !self.in_flight.contains_key(id))
            .map(|(&id,&(revision,at))| (at,id,revision)).collect();
        due.sort_unstable();
        due.truncate(MAX_READS.saturating_sub(self.in_flight.len()));
        due.into_iter().map(|(_,id,revision)| {
            self.in_flight.insert(id,revision); (id,revision)
        }).collect()
    }
    fn finish(&mut self, guid:u64, revision:u64, success:bool, now:Instant) -> bool {
        self.in_flight.remove(&guid);
        if self.dirty.get(&guid).map(|v|v.0) != Some(revision) { return false; }
        if success { self.dirty.remove(&guid); true }
        else { self.dirty.insert(guid,(revision,now+Duration::from_secs(5))); false }
    }
}
type ReadJob = tokio::task::JoinHandle<Result<[u32;2],String>>;
#[derive(Default)]
struct RefreshState { queue: RefreshQueue, jobs: BTreeMap<u64,(u64,ReadJob)> }
static STATE: LazyLock<Mutex<RefreshState>> = LazyLock::new(|| Mutex::new(RefreshState::default()));

pub fn changed(player: u64) {
    STATE.lock().unwrap().queue.changed(player, Instant::now());
}

pub fn login_refreshed(player:u64) {
    let mut state=STATE.lock().unwrap();
    if state.queue.dirty.contains_key(&player) {
        state.queue.changed(player,Instant::now());
    }
}

pub fn items_from_counts(counts: [u32;2]) -> Vec<Item> {
    PACK_ITEM_IDS.into_iter().zip(counts).filter(|(_,n)| *n>0)
        .map(|(id,quantity)| Item {definition_id:id,tint:0,guid:id,quantity,
            num_consumed:0,last_use_time:0,market_data:MarketData::None,unknown2:false}).collect()
}

pub fn refresh_pending(game: &GameServer) -> Vec<Broadcast> {
    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() != Ok("1") { return vec![]; }
    let Some(repos) = game.player_repositories() else { return vec![]; };
    let finished = {
        let mut state=STATE.lock().unwrap();
        let ids:Vec<_>=state.jobs.iter().filter(|(_,(_,j))|j.is_finished()).map(|(&id,_)|id).collect();
        ids.into_iter().map(|id| {let (revision,job)=state.jobs.remove(&id).unwrap();(id,revision,job)}).collect::<Vec<_>>()
    };
    let mut broadcasts=Vec::new();
    for (guid,revision,job) in finished {

        let result=crate::DB_RUNTIME.block_on(job).map_err(|e|e.to_string()).and_then(|r|r);
        let Ok(counts)=result else {
            STATE.lock().unwrap().queue.finish(guid,revision,false,Instant::now());
            crate::info!("Card Assault pack summary deferred for player {}",guid);
            continue;
        };
        let applied=game.lock_enforcer().read_characters(|_| CharacterLockRequest {
            read_guids:vec![],write_guids:vec![guid],
            character_consumer:|_,_,mut characters,_| {

                if !STATE.lock().unwrap().queue.finish(guid,revision,true,Instant::now()) {return vec![];}
                let Some(character)=characters.get_mut(&guid) else {return vec![];};
                let CharacterType::Player(player)=&mut character.stats.character_type else {return vec![];};
                let mut packets=Vec::new();
                for id in PACK_ITEM_IDS {
                    player.inventory.remove(&id);
                    packets.push(GamePacket::serialize(&TunneledPacket {unknown1:true,inner:ItemDelete {guid:id}}));
                }
                for item in items_from_counts(counts) {
                    if let Some(definition)=game.items().get(&item.definition_id) {
                        player.inventory.insert(item.guid);
                        packets.push(GamePacket::serialize(&TunneledPacket {unknown1:true,
                            inner:AddItems {data:AddItemsData {item,definition:definition.clone()}}}));
                    }
                }
                vec![Broadcast::Single(guid as u32,packets)]
            },
        });
        broadcasts.extend(applied);
    }
    let work=STATE.lock().unwrap().queue.reserve(Instant::now());
    for (guid,revision) in work {
        let repo=repos.card_assault.clone();
        let job=crate::DB_RUNTIME.spawn(async move {
            tokio::time::timeout(Duration::from_secs(5),repo.pack_counts(guid)).await
                .map_err(|_|"Pack summary timeout".to_owned())?.map_err(|e|e.to_string())
        });
        STATE.lock().unwrap().jobs.insert(guid,(revision,job));
    }
    broadcasts
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_assault_pack_refresh_bounds_work_and_discards_superseded_reads() {
        let mut q=RefreshQueue::default();let now=Instant::now();
        for id in 1..=12 {q.changed(id,now);}
        let work=q.reserve(now);assert_eq!(work.len(),4);assert!(q.reserve(now).is_empty());
        let (id,revision)=work[0];q.changed(id,now);
        assert!(!q.finish(id,revision,true,now));assert!(q.dirty.contains_key(&id));

        let more=q.reserve(now);assert_eq!(more.len(),1);
        let (id,revision)=work[1];
        assert!(!q.finish(id,revision,false,now));
        assert!(q.dirty[&id].1>now);
        let (id,revision)=work[2];assert!(q.finish(id,revision,true,now));
        assert!(!q.dirty.contains_key(&id));
        assert_eq!(items_from_counts([25,1000]).iter().map(|i|i.quantity).collect::<Vec<_>>(),vec![25,1000]);
    }
    #[test]
    fn card_assault_item_delete_matches_native_reader() {
        let bytes = GamePacket::serialize(&ItemDelete { guid: 190000 });

        assert_eq!(bytes, [0x26, 0, 4, 0, 0x30, 0xe6, 2, 0]);
    }
}
