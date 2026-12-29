//! What a leave confirmation covers. Never act on a stale roster or another group's keys.

use super::*;
use crate::data::conversation::ROLE_OWNER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeavingAs {
    Member,
    CoOwner,
    LastOwner,
    Alone,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Departure {
    conversation: [u8; 16],
    group: [u8; 32],
    me: [u8; 32],
    members: Vec<([u8; 32], u8)>,
    waiting: Vec<GroupChange>,
}

impl Departure {
    pub fn review(conversation: [u8; 16]) -> Result<Self> {
        let _access = crate::privacy::require_access(&conversation)?;
        let group = require_group(&conversation)?;
        let _operation = crate::mls::recovery::operation_lock(&group).lock();
        Self::read(conversation)
    }

    fn read(conversation: [u8; 16]) -> Result<Self> {
        let group = require_group(&conversation)?;
        ensure!(Conversation::has_signed_rules(&conversation),
            refused("This group needs to be updated before you can leave."));
        let me = Identity::require_ipk()?;
        let state = require_state(&conversation)?;
        let roster = Conversation::active_members(&conversation);
        ensure!(roster.contains(&me) && !is_leaving(&conversation),
            refused("You're no longer in this group."));
        let mut members: Vec<_> = roster.into_iter().map(|who| (who, state.role(&who))).collect();
        members.sort_unstable();
        let waiting = waiting(&conversation).into_iter().filter(|change| {
            matches!(change, GroupChange::Role { .. } | GroupChange::Remove { .. })
        }).collect();
        Ok(Self { conversation, group, me, members, waiting })
    }

    pub fn leaving_as(&self) -> LeavingAs {
        if self.members.len() == 1 {
            LeavingAs::Alone
        } else if !self.members.contains(&(self.me, ROLE_OWNER)) {
            LeavingAs::Member
        } else if self.members.iter().any(|&(who, role)| who != self.me && role == ROLE_OWNER) {
            LeavingAs::CoOwner
        } else {
            LeavingAs::LastOwner
        }
    }

    pub fn is_owner(&self, who: &[u8]) -> bool {
        self.members.iter().any(|(key, role)| key == who && *role == ROLE_OWNER)
    }

    pub fn appointing(&self) -> bool {
        self.waiting.iter().any(|change| matches!(change, GroupChange::Role { role: ROLE_OWNER, .. }))
    }

    pub fn can_appoint(&self, who: &[u8]) -> bool {
        self.leaving_as() == LeavingAs::LastOwner && !self.appointing()
            && who != self.me && self.members.iter().any(|(key, _)| key == who)
            && !self.waiting.iter().any(|change| match change {
                GroupChange::Role { who: target, .. } | GroupChange::Remove { who: target } => target.0 == who,
                _ => false,
            })
    }

    /// Held until the leave is durable or the appointment is queued.
    pub(super) fn check(&self) -> Result<parking_lot::MutexGuard<'static, ()>> {
        let operation = crate::mls::recovery::operation_lock(&self.group).lock();
        ensure!(Self::read(self.conversation)? == *self,
            refused("Group members or roles changed. Review the group and try again."));
        Ok(operation)
    }

    pub async fn appoint(self, who: [u8; 32]) -> Result<bool> {
        ensure!(self.can_appoint(&who), refused("Choose a current member of this group."));
        let change = GroupChange::Role { who: who.into(), role: ROLE_OWNER };
        ask_reviewed(self.conversation, change, Some(self)).await
    }

    pub fn confirm(self) -> Result<()> {
        let _access = crate::privacy::require_access(&self.conversation)?;
        let _operation = self.check()?;
        leave_now(self.conversation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ScopedCore, data::identity};

    #[tokio::test]
    async fn cancellation_and_changed_roles_never_queue_an_old_decision() {
        let scope = ScopedCore::new();
        let me = identity(&scope.core.db.identity().lock(), 3).verifying_key().to_bytes();
        let (other, third, group) = ([4; 32], [5; 32], [6; 32]);
        let roster = [me, other, third];
        let id = Conversation::join_group(&me, &roster).unwrap();
        Conversation::bind_group(&id, &group).unwrap();
        let mut meta = GroupMeta::founded("Group".into(), me);
        Conversation::sync_group(&id, &roster, Some(&meta)).unwrap();
        let review = Departure::review(id).unwrap();
        assert_eq!(review.leaving_as(), LeavingAs::LastOwner);
        assert!(review.can_appoint(&other));
        drop(review);
        assert!(!member_requests::left(&group) && pending(&id).is_empty());

        let stale = Departure::review(id).unwrap();
        meta.state.as_mut().unwrap().owners.push(other);
        Conversation::sync_group(&id, &roster, Some(&meta)).unwrap();
        assert!(stale.clone().appoint(third).await.is_err());
        assert!(stale.confirm().is_err());
        let co_owner = Departure::review(id).unwrap();
        assert_eq!(co_owner.leaving_as(), LeavingAs::CoOwner);
        meta.state.as_mut().unwrap().owners = vec![me];
        Conversation::sync_group(&id, &[me, third], Some(&meta)).unwrap();
        assert!(co_owner.confirm().is_err());
        assert!(!member_requests::left(&group) && pending(&id).is_empty());
    }

    #[tokio::test]
    async fn failed_leave_cannot_escape_on_retry_or_delete_history() {
        let scope = ScopedCore::new();
        let me = identity(&scope.core.db.identity().lock(), 3).verifying_key().to_bytes();
        let (owner, group) = ([4; 32], [5; 32]);
        let roster = [me, owner];
        let id = Conversation::join_group(&owner, &roster).unwrap();
        Conversation::bind_group(&id, &group).unwrap();
        let meta = GroupMeta::founded("Group".into(), owner);
        Conversation::sync_group(&id, &roster, Some(&meta)).unwrap();
        Message::save_incoming(id, owner, &[7; 16], "History", now_secs(), None).unwrap();
        let review = Departure::review(id).unwrap();
        assert_eq!(review.leaving_as(), LeavingAs::Member);
        // Fail only the second write, after the signed request has been staged.
        scope.core.db.messages().lock().execute_batch(
            "CREATE TEMP TRIGGER reject_leave BEFORE INSERT ON app_prefs
             WHEN NEW.key LIKE 'group_pending:%'
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
        ).unwrap();
        assert!(review.clone().confirm().is_err());
        assert!(!member_requests::left(&group));
        assert!(!is_leaving(&id));
        scope.core.db.messages().lock().execute_batch("DROP TRIGGER temp.reject_leave").unwrap();
        review.confirm().unwrap();
        assert!(member_requests::left(&group) && is_leaving(&id));
        assert_eq!(Message::get_messages(&id, 10, "")[0].content, "History");
    }
}
