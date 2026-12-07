use crate::quic::handler::client::ClientCtxHandle;
use anyhow::Result;
use common::proto::{
    Sender,
    client_rel::SRelayPacket,
    profile::{Request, Response},
};

pub(super) async fn handle(
    request: Request, ctx: ClientCtxHandle, tx: &mut quinn::SendStream,
) -> Result<()> {
    let write = matches!(request, Request::Publish(_));
    let allowed =
        if write { ctx.limits.profile_write.check() } else { ctx.limits.profile_read.check() };
    if allowed.is_err() {
        SRelayPacket::Profile(Response::Rejected).send(tx).await?;
        return Ok(());
    }
    let owner = ctx.ipk.to_bytes();
    let store = ctx.relay.store.clone();
    let notify = if let Request::Publish(p) = &request {
        let store = store.clone();
        let field = p.field;
        tokio::task::spawn_blocking(move || store.profiles.readers(&owner, field)).await??
    } else {
        vec![]
    };
    let reply = tokio::task::spawn_blocking(move || -> Result<Response> {
        let accepted = match request {
            Request::Publish(value) => store.profiles.publish(&owner, &value)?,
            Request::Head { field } => return store.profiles.head(&owner, field),
            Request::Fetch { owner: target, field, known_version, access } => {
                let access: Vec<[u8; 32]> = access.into_iter().map(|a| a.0).collect();
                return store.profiles.fetch(&owner, &target.0, field, known_version, &access);
            },
        };
        Ok(if accepted { Response::Accepted } else { Response::Rejected })
    })
    .await??;
    if write && reply == Response::Accepted {
        ctx.relay.store.persist_barrier().wait().await?;
    }
    if reply == Response::Accepted && !notify.is_empty() {
        let connections: Vec<_> = {
            let clients = ctx.relay.clients.read();
            notify.into_iter().flat_map(|reader| clients.of(&reader)).map(|(_, c)| c).collect()
        };
        super::spawn_tied(&ctx.cancel, async move {
            let tasks = connections
                .into_iter()
                .map(|connection| async move {
                    let _ = tokio::time::timeout(super::STREAM_OPEN_TIMEOUT, async {
                        let (mut tx, _) = connection.open_bi().await?;
                        SRelayPacket::ProfileChanged { owner: owner.into() }.send(&mut tx).await?;
                        tx.finish()?;
                        Ok::<_, anyhow::Error>(())
                    })
                    .await;
                })
                .collect();
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                super::bounded_fanout(tasks, 8),
            )
            .await;
        });
    }
    SRelayPacket::Profile(reply).send(tx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::profiles::tests::fixture;
    use crate::test_support::{Client, Node, key};
    use common::proto::{client_rel::CRelayPacket, pack::Unpacker, profile::Field};

    async fn request(client: &Client, request: Request) -> Response {
        let mut replies = client.request(vec![CRelayPacket::Profile(request)]).await;
        assert_eq!(replies.len(), 1);
        let SRelayPacket::Profile(reply) = replies.remove(0) else { panic!("profile response") };
        reply
    }
    fn fetch(owner: [u8; 32], known: Option<u64>, access: [u8; 32]) -> Request {
        Request::Fetch { owner: owner.into(), field: Field::Avatar, known_version: known, access: vec![access.into()] }
    }
    #[tokio::test]
    async fn local_profiles_replace_without_queueing_and_notify_readers_that_fetched() {
        let node = Node::start(90, false).await;
        let owner = Client::connect(&node).await;
        let viewer = Client::connect(&node).await;
        let outsider = Client::connect(&node).await;
        let (a, b, c) = (key(31), key(41), key(51));
        assert!(owner.authenticate(&a, &a, &owner.connection).await);
        assert!(viewer.authenticate(&b, &b, &viewer.connection).await);
        assert!(outsider.authenticate(&c, &c, &outsider.connection).await);
        let who = a.verifying_key().to_bytes();
        let published = fixture(1, [42; 32]);
        assert_eq!(request(&owner, Request::Publish(published.clone())).await, Response::Accepted);
        assert_eq!(request(&viewer, fetch(who, None, [42; 32])).await, Response::Value(published.clone()));
        assert_eq!(request(&viewer, fetch(who, Some(1), [42; 32])).await, Response::Unchanged);
        assert_eq!(request(&outsider, fetch(who, None, [0; 32])).await, Response::Rotated);
        let rotated = fixture(2, [43; 32]);
        assert_eq!(request(&owner, Request::Publish(rotated)).await, Response::Accepted);
        assert_eq!(request(&owner, Request::Publish(published)).await, Response::Rejected);
        let (_tx, mut rx) =
            tokio::time::timeout(std::time::Duration::from_secs(5), viewer.connection.accept_bi())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(SRelayPacket::unpack(&mut rx).await.unwrap(), SRelayPacket::ProfileChanged { owner: who.into() });
        assert_eq!(request(&viewer, fetch(who, Some(1), [42; 32])).await, Response::Rotated);
        assert_eq!(node.relay.store.messages.len().unwrap(), 0);
        assert_eq!(node.relay.store.queue.len().unwrap(), 0);
    }
}
