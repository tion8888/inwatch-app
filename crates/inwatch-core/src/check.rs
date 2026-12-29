//! An independent comparison of the local copy with the server. It changes nothing.
//!
//! It shares no code with sync's own repairs, so that it can catch mistakes in them.
use crate::{
    provider::{MailProvider, UNREAD},
    store::Store,
};
use std::collections::{BTreeSet, HashSet};

/// A label and a message that carries it. An empty label stands for the message itself.
pub type Fact = (String, String);

/// The number of facts the server states, and those on which the two sides differ.
pub async fn differences<P: MailProvider>(
    store: &Store,
    account: i64,
    provider: &P,
) -> Result<(usize, HashSet<Fact>), Box<dyn std::error::Error + Send + Sync>> {
    let mut labels: BTreeSet<String> = provider.labels().await?.into_iter().map(|l| l.id).collect();
    labels.extend([String::new(), UNREAD.into()]);
    let mut server = HashSet::new();
    for l in labels {
        let mut page = None;
        loop {
            let p = provider.list((!l.is_empty()).then_some(l.as_str()), page.as_deref()).await?;
            server.extend(p.ids.into_iter().map(|i| (l.clone(), i)));
            page = p.next;
            if page.is_none() {
                break;
            }
        }
    }
    let local: HashSet<Fact> = store.with_reader(|db| {
        db.prepare(
            "SELECT '', remote_id FROM message WHERE account = ?1
             UNION ALL SELECT ?2, remote_id FROM message WHERE account = ?1 AND unread = 1
             UNION ALL SELECT l.remote_id, m.remote_id FROM membership x JOIN label l ON l.id = x.label
                JOIN message m ON m.id = x.message WHERE m.account = ?1",
        )?
        .query_map((account, UNREAD), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
    })?;
    Ok((server.len(), server.symmetric_difference(&local).cloned().collect()))
}
