//! Telegram caller access policy.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
enum GroupGrant {
    AllMembers,
    Users(HashSet<u64>),
}

/// Allow-list policy for Telegram chats and users.
///
/// Private grants never authorize group actions. Group grants are scoped to
/// one chat and always require an identified sender.
#[derive(Debug, Clone, Default)]
pub struct TelegramAccessPolicy {
    allowed_chats: HashSet<i64>,
    allowed_users: HashSet<u64>,
    groups: HashMap<i64, GroupGrant>,
}

impl TelegramAccessPolicy {
    /// Creates an allow-list policy.
    #[must_use]
    pub fn new(
        allowed_chats: impl IntoIterator<Item = i64>,
        allowed_users: impl IntoIterator<Item = u64>,
    ) -> Self {
        Self {
            allowed_chats: allowed_chats.into_iter().collect(),
            allowed_users: allowed_users.into_iter().collect(),
            groups: HashMap::new(),
        }
    }

    /// Enables all configured commands for verified members of this group.
    pub fn allow_all_members(&mut self, chat: i64) {
        self.groups.insert(chat, GroupGrant::AllMembers);
    }

    /// Enables all configured commands for specific users in this group.
    pub fn allow_group_users(&mut self, chat: i64, users: impl IntoIterator<Item = u64>) {
        self.groups.insert(chat, GroupGrant::Users(users.into_iter().collect()));
    }

    /// Checks configured grants. All-member grants also require a live
    /// membership check by the Telegram handler.
    #[must_use]
    pub fn is_allowed(&self, chat_id: i64, user_id: Option<u64>) -> bool {
        if chat_id < 0 {
            return match (self.groups.get(&chat_id), user_id) {
                (Some(GroupGrant::AllMembers), Some(_)) => true,
                (Some(GroupGrant::Users(users)), Some(id)) => users.contains(&id),
                _ => false,
            };
        }
        self.allowed_chats.contains(&chat_id)
            || user_id.is_some_and(|user_id| self.allowed_users.contains(&user_id))
    }

    pub(super) fn requires_membership(&self, chat: i64) -> bool {
        matches!(self.groups.get(&chat), Some(GroupGrant::AllMembers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_chat_or_user() {
        let policy = TelegramAccessPolicy::new([100], [42]);

        assert!(policy.is_allowed(100, None));
        assert!(policy.is_allowed(1, Some(42)));
        assert!(!policy.is_allowed(1, Some(7)));
    }

    #[test]
    fn private_and_group_grants_are_independent() {
        let mut policy = TelegramAccessPolicy::new([-10], [42]);
        policy.allow_group_users(-11, [7]);
        policy.allow_all_members(-12);
        assert!(!policy.is_allowed(-10, Some(42)));
        assert!(!policy.is_allowed(-11, Some(42)));
        assert!(policy.is_allowed(-11, Some(7)));
        assert!(!policy.is_allowed(7, Some(7)));
        assert!(policy.is_allowed(-12, Some(99)));
        assert!(!policy.is_allowed(-12, None));
        assert!(policy.requires_membership(-12));
        assert!(!policy.requires_membership(-11));
    }

    #[test]
    fn empty_policy_denies_everyone() {
        let policy = TelegramAccessPolicy::default();

        assert!(!policy.is_allowed(1, Some(42)));
        assert!(!policy.is_allowed(1, None));
    }
}
