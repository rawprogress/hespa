//! Cross-channel identity links: identities in one group are the same person.

use std::collections::BTreeMap;

use chrono::Utc;
use hespa_proto::{IdentityGroup, IdentityRef};
use rusqlite::params;
use uuid::Uuid;

use super::{DbError, Store};

impl Store {
    /// Every link group, members sorted, groups ordered by their first member.
    pub fn list_identity_groups(&self) -> Result<Vec<IdentityGroup>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT identity, group_id FROM identity_links")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut groups: BTreeMap<String, Vec<IdentityRef>> = BTreeMap::new();
        for row in rows {
            let (identity, group) = row?;
            if let Ok(r) = IdentityRef::parse(&identity) {
                groups.entry(group).or_default().push(r);
            }
        }
        let mut out: Vec<IdentityGroup> = groups
            .into_iter()
            .filter_map(|(id, mut identities)| {
                identities.sort();
                Some(IdentityGroup {
                    id: Uuid::parse_str(&id).ok()?,
                    identities,
                })
            })
            .filter(|g| g.identities.len() > 1)
            .collect();
        out.sort_by(|a, b| a.identities.first().cmp(&b.identities.first()));
        Ok(out)
    }

    /// Links `identities` into one group, merging any groups they already belong to.
    pub fn link_identities(&self, identities: &[IdentityRef]) -> Result<IdentityGroup, DbError> {
        let mut keys: Vec<String> = identities.iter().map(IdentityRef::key).collect();
        keys.sort();
        keys.dedup();
        if keys.len() < 2 {
            return Err(DbError::InvalidInput(
                "link at least two different identities (e.g. telegram:123 slack:U0123)"
                    .to_owned(),
            ));
        }
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let mut existing_groups = Vec::new();
        for key in &keys {
            let group: Option<String> = tx
                .query_row(
                    "SELECT group_id FROM identity_links WHERE identity = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .ok();
            if let Some(g) = group {
                existing_groups.push(g);
            }
        }
        let group_id = existing_groups
            .first()
            .cloned()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        for other in existing_groups.iter().filter(|g| **g != group_id) {
            tx.execute(
                "UPDATE identity_links SET group_id = ?1 WHERE group_id = ?2",
                params![group_id, other],
            )?;
        }
        let now = Utc::now().to_rfc3339();
        for key in &keys {
            tx.execute(
                "INSERT INTO identity_links (identity, group_id, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(identity) DO UPDATE SET group_id = excluded.group_id",
                params![key, group_id, now],
            )?;
        }
        tx.commit()?;
        drop(conn);
        let id = Uuid::parse_str(&group_id)
            .map_err(|e| DbError::InvalidInput(format!("bad group id: {e}")))?;
        self.list_identity_groups()?
            .into_iter()
            .find(|g| g.id == id)
            .ok_or_else(|| DbError::InvalidInput("identity group vanished".to_owned()))
    }

    /// Removes `identity` from its group; a group left with one member is deleted.
    /// Returns `false` when the identity was not linked.
    pub fn unlink_identity(&self, identity: &IdentityRef) -> Result<bool, DbError> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let group: Option<String> = tx
            .query_row(
                "SELECT group_id FROM identity_links WHERE identity = ?1",
                params![identity.key()],
                |row| row.get(0),
            )
            .ok();
        let Some(group) = group else {
            return Ok(false);
        };
        tx.execute(
            "DELETE FROM identity_links WHERE identity = ?1",
            params![identity.key()],
        )?;
        let left: i64 = tx.query_row(
            "SELECT COUNT(*) FROM identity_links WHERE group_id = ?1",
            params![group],
            |row| row.get(0),
        )?;
        if left < 2 {
            tx.execute(
                "DELETE FROM identity_links WHERE group_id = ?1",
                params![group],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use hespa_proto::ChannelKind;

    use super::*;

    fn r(raw: &str) -> IdentityRef {
        IdentityRef::parse(raw).unwrap()
    }

    #[test]
    fn link_merge_and_unlink_identity_groups() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        assert!(store.list_identity_groups().unwrap().is_empty());
        assert!(store.link_identities(&[r("telegram:1")]).is_err());

        let g1 = store
            .link_identities(&[r("telegram:1"), r("slack:U2")])
            .unwrap();
        assert_eq!(g1.identities, vec![r("telegram:1"), r("slack:U2")]);
        let g2 = store
            .link_identities(&[r("discord:3"), r("discord:4")])
            .unwrap();
        assert_ne!(g1.id, g2.id);

        // Linking across groups merges them.
        let merged = store
            .link_identities(&[r("slack:U2"), r("discord:3")])
            .unwrap();
        assert_eq!(merged.identities.len(), 4);
        assert_eq!(store.list_identity_groups().unwrap().len(), 1);
        assert_eq!(
            merged.identities[0],
            IdentityRef::new(ChannelKind::Telegram, "1")
        );

        assert!(store.unlink_identity(&r("discord:4")).unwrap());
        assert!(!store.unlink_identity(&r("discord:4")).unwrap());
        assert!(store.unlink_identity(&r("discord:3")).unwrap());
        assert!(store.unlink_identity(&r("slack:U2")).unwrap());
        // One member left: the group is gone.
        assert!(store.list_identity_groups().unwrap().is_empty());
    }
}
