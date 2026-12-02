use games::{Game, GamesClient};
use std::sync::{Arc, PoisonError, RwLock};

/// How many popular games are fetched from the games service.
const POPULAR_GAMES_LIMIT: u16 = 100;

/// The currently most popular multiplayer games, most popular first. Cheap to clone; clones share
/// the same list.
#[derive(Debug, Clone, Default)]
pub(crate) struct PopularGames(Arc<RwLock<Arc<[Game]>>>);

impl PopularGames {
    /// The current list. Empty until the first successful refresh.
    pub(crate) fn get(&self) -> Arc<[Game]> {
        Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Replaces the list, unless `games` is empty. An empty answer usually means that the service
    /// hasn't synced yet, and that is worse than a list that is a bit old.
    pub(crate) fn update(&self, games: Vec<Game>) -> bool {
        if games.is_empty() {
            return false;
        }
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = games.into();
        true
    }

    /// Fetches the list from the games service. The old list is kept when that fails.
    #[tracing::instrument(skip_all)]
    pub(crate) async fn refresh(&self, client: &GamesClient) {
        match client.popular_multiplayer(POPULAR_GAMES_LIMIT).await {
            Ok(games) => {
                if self.update(games) {
                    tracing::info!("Updated popular games");
                } else {
                    tracing::warn!("The games service returned no popular games");
                }
            }
            Err(error) => tracing::error!("Error fetching popular games: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(id: u32, name: &str) -> Game {
        Game {
            id,
            name: name.into(),
        }
    }

    #[test]
    fn starts_empty() {
        assert!(PopularGames::default().get().is_empty());
    }

    #[test]
    fn update_replaces_the_list_for_every_clone() {
        let popular = PopularGames::default();
        let clone = popular.clone();

        assert!(popular.update(vec![game(1, "A"), game(2, "B")]));

        assert_eq!(clone.get().as_ref(), [game(1, "A"), game(2, "B")]);
    }

    #[test]
    fn empty_update_keeps_the_old_list() {
        let popular = PopularGames::default();
        popular.update(vec![game(1, "A")]);

        assert!(!popular.update(Vec::new()));

        assert_eq!(popular.get().as_ref(), [game(1, "A")]);
    }
}
