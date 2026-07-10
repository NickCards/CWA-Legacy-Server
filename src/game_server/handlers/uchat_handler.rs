use crate::game_server::{
    packets::{
        social_system::{FriendEntry as SocialFriendEntry, FriendsListPacket},
        uchat_commands::*,
    },
    Broadcast, GameServer, ProcessPacketError,
};
use crate::info;
use once_cell::sync::Lazy;
use packet_serialize::SerializePacket;
use std::collections::HashMap;
use std::sync::RwLock;

pub struct OnlinePlayerTracker {
    online_players: RwLock<HashMap<u64, (String, String)>>,
}

impl OnlinePlayerTracker {
    pub fn new() -> Self {
        Self {
            online_players: RwLock::new(HashMap::new()),
        }
    }

    pub fn player_online(&self, player_guid: u64, player_name: String, zone_name: String) {
        let mut players = self.online_players.write().unwrap();
        players.insert(player_guid, (player_name, zone_name));
    }

    pub fn player_offline(&self, player_guid: u64) -> Option<(String, String)> {
        let mut players = self.online_players.write().unwrap();
        players.remove(&player_guid)
    }

    pub fn is_online(&self, player_guid: u64) -> bool {
        let players = self.online_players.read().unwrap();
        players.contains_key(&player_guid)
    }

    pub fn get_player_info(&self, player_guid: u64) -> Option<(String, String)> {
        let players = self.online_players.read().unwrap();
        players.get(&player_guid).cloned()
    }

    pub fn count(&self) -> usize {
        self.online_players.read().unwrap().len()
    }

    #[allow(dead_code)]
    pub fn get_online_guids(&self) -> Vec<u64> {
        let players = self.online_players.read().unwrap();
        players.keys().cloned().collect()
    }

    #[allow(dead_code)]
    pub fn update_zone(&self, player_guid: u64, zone_name: String) {
        let mut players = self.online_players.write().unwrap();
        if let Some((name, _)) = players.get(&player_guid).cloned() {
            players.insert(player_guid, (name, zone_name));
        }
    }
}

impl Default for OnlinePlayerTracker {
    fn default() -> Self {
        Self::new()
    }
}

pub static ONLINE_PLAYERS: Lazy<OnlinePlayerTracker> = Lazy::new(OnlinePlayerTracker::new);

pub fn send_friend_list(
    player_guid: u64,
    player_sender_id: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut broadcasts = Vec::new();

    if let Some(player_repos) = game_server.player_repositories() {
        match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
            Ok(rt) => match rt.block_on(player_repos.friends.get_friends(player_guid)) {
                Ok(db_friends) => {
                    let friend_entries: Vec<SocialFriendEntry> = db_friends
                        .iter()
                        .map(|f| {
                            let (online_status, location, world_id): (u8, String, u32) =
                                if ONLINE_PLAYERS.is_online(f.friend_guid) {
                                    if let Some((_, zone)) =
                                        ONLINE_PLAYERS.get_player_info(f.friend_guid)
                                    {
                                        (1u8, zone, 24)
                                    } else {
                                        (1u8, "Online".to_string(), 24)
                                    }
                                } else {
                                    (0u8, "Offline".to_string(), 0)
                                };

                            SocialFriendEntry {
                                friend_guid: f.friend_guid as u32,
                                friend_name: f.friend_name.clone(),
                                online_status,
                                location,
                                world_id,
                                x_location: 0.0,
                                z_location: 0.0,
                            }
                        })
                        .collect();

                    let friends_packet = FriendsListPacket {
                        owner_guid: player_sender_id,
                        friends: friend_entries,
                    };

                    let separate_packets = friends_packet.get_separate_packets();
                    let wrapped: Vec<Vec<u8>> = separate_packets
                        .iter()
                        .map(|pkt| crate::game_server::wrap_in_tunneled_client(pkt))
                        .collect();
                    broadcasts.push(Broadcast::Single(player_sender_id, wrapped));
                }
                Err(e) => {
                    info!("Failed to load friends from database: {}", e);
                }
            },
            Err(e) => {
                info!("Failed to create runtime for friends: {}", e);
            }
        }
    } else {
        let friends_packet = FriendsListPacket {
            owner_guid: player_sender_id,
            friends: Vec::new(),
        };

        let wrapped: Vec<Vec<u8>> = friends_packet
            .get_separate_packets()
            .iter()
            .map(|pkt| crate::game_server::wrap_in_tunneled_client(pkt))
            .collect();
        broadcasts.push(Broadcast::Single(player_sender_id, wrapped));
    }

    Ok(broadcasts)
}

pub fn notify_friends_of_login(
    player_guid: u64,
    player_name: &str,
    zone_name: &str,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut broadcasts = Vec::new();

    if let Some(player_repos) = game_server.player_repositories() {
        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
        {
            if let Ok(friends) = rt.block_on(player_repos.friends.get_friends(player_guid)) {
                for friend in friends {
                    if ONLINE_PLAYERS.is_online(friend.friend_guid) {
                        let friend_sender_id = (friend.friend_guid & 0xFFFFFFFF) as u32;

                        let notification = FriendLoginNotification {
                            friend_guid: player_guid,
                            friend_name: player_name.to_string(),
                            location: zone_name.to_string(),
                        };
                        let mut buffer = Vec::new();
                        notification.serialize(&mut buffer);
                        broadcasts.push(Broadcast::Single(friend_sender_id, vec![buffer]));
                    }
                }
            }
        }
    }

    Ok(broadcasts)
}

pub fn notify_friends_of_logout(
    player_guid: u64,
    player_name: &str,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut broadcasts = Vec::new();

    if let Some(player_repos) = game_server.player_repositories() {
        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
        {
            if let Ok(friends) = rt.block_on(player_repos.friends.get_friends(player_guid)) {
                for friend in friends {
                    if ONLINE_PLAYERS.is_online(friend.friend_guid) {
                        let friend_sender_id = (friend.friend_guid & 0xFFFFFFFF) as u32;

                        let notification = FriendLogoutNotification {
                            friend_guid: player_guid,
                            friend_name: player_name.to_string(),
                        };
                        let mut buffer = Vec::new();
                        notification.serialize(&mut buffer);
                        broadcasts.push(Broadcast::Single(friend_sender_id, vec![buffer]));
                    }
                }
            }
        }
    }

    Ok(broadcasts)
}

pub fn handle_friend_added(
    sender_guid: u64,
    sender_name: &str,
    sender_id: u32,
    target_guid: u64,
    target_name: &str,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut broadcasts = Vec::new();

    let (target_online, target_location): (u8, String) = if ONLINE_PLAYERS.is_online(target_guid) {
        if let Some((_, zone)) = ONLINE_PLAYERS.get_player_info(target_guid) {
            (1u8, zone)
        } else {
            (1u8, "Online".to_string())
        }
    } else {
        (0u8, "Offline".to_string())
    };

    let sender_confirmation = FriendAddedConfirmation {
        friend_guid: target_guid,
        friend_name: target_name.to_string(),
        online_status: target_online,
        location: target_location.clone(),
    };
    let mut sender_buffer = Vec::new();
    sender_confirmation.serialize(&mut sender_buffer);
    broadcasts.push(Broadcast::Single(sender_id, vec![sender_buffer]));

    broadcasts.extend(send_friend_list(sender_guid, sender_id, game_server)?);

    if ONLINE_PLAYERS.is_online(target_guid) {
        let target_sender_id = (target_guid & 0xFFFFFFFF) as u32;

        let (sender_online, sender_location): (u8, String) =
            if ONLINE_PLAYERS.is_online(sender_guid) {
                if let Some((_, zone)) = ONLINE_PLAYERS.get_player_info(sender_guid) {
                    (1u8, zone)
                } else {
                    (1u8, "Online".to_string())
                }
            } else {
                (0u8, "Offline".to_string())
            };

        let target_confirmation = FriendAddedConfirmation {
            friend_guid: sender_guid,
            friend_name: sender_name.to_string(),
            online_status: sender_online,
            location: sender_location,
        };
        let mut target_buffer = Vec::new();
        target_confirmation.serialize(&mut target_buffer);
        broadcasts.push(Broadcast::Single(target_sender_id, vec![target_buffer]));

        broadcasts.extend(send_friend_list(
            target_guid,
            target_sender_id,
            game_server,
        )?);
    }

    Ok(broadcasts)
}

pub fn handle_friend_removed(
    sender_guid: u64,
    sender_id: u32,
    target_guid: u64,
    target_name: &str,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut broadcasts = Vec::new();

    let sender_confirmation = FriendRemovedConfirmation {
        friend_guid: target_guid,
        friend_name: target_name.to_string(),
    };
    let mut sender_buffer = Vec::new();
    sender_confirmation.serialize(&mut sender_buffer);
    broadcasts.push(Broadcast::Single(sender_id, vec![sender_buffer]));

    broadcasts.extend(send_friend_list(sender_guid, sender_id, game_server)?);

    if ONLINE_PLAYERS.is_online(target_guid) {
        let target_sender_id = (target_guid & 0xFFFFFFFF) as u32;
        broadcasts.extend(send_friend_list(
            target_guid,
            target_sender_id,
            game_server,
        )?);
    }

    Ok(broadcasts)
}
