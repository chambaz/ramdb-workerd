// Caller sends intent, never an absolute count derived from a stale read.
use ramdb_objects::{Objects, service::Batched};
use std::{io, num::NonZeroU32};
use tokio::task::JoinSet;

#[derive(Clone, Copy)]
enum Command {
    Restock(NonZeroU32),
    Reserve(NonZeroU32),
}

#[derive(Debug, PartialEq)]
enum Reply {
    Remaining(u32),
    SoldOut,
}

fn apply(stock: &mut u32, command: Command) -> io::Result<Reply> {
    *stock = match command {
        Command::Restock(n) => stock
            .checked_add(n.get())
            .ok_or_else(|| io::Error::other("overflow"))?,
        Command::Reserve(n) => match stock.checked_sub(n.get()) {
            Some(left) => left,
            None => return Ok(Reply::SoldOut),
        },
    };
    Ok(Reply::Remaining(*stock))
}

#[test]
fn concurrent_commands_get_individual_results() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |s: &str| dir.path().join(s);
    let pool = Batched::start(Objects::<u32>::open(path("db"), path("bucket"))?, 32)?;
    let one = NonZeroU32::MIN;
    tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(async {
            for (command, requests, expected) in [
                (Command::Restock(one), 16, 1..17),
                (Command::Reserve(one), 32, 0..16),
            ] {
                let mut tasks = JoinSet::new();
                for _ in 0..requests {
                    let pool = pool.clone();
                    tasks.spawn(async move {
                        pool.update("offer", move |left| apply(left, command)).await
                    });
                }
                let mut replies = vec![];
                let mut declined = 0;
                while let Some(reply) = tasks.join_next().await {
                    match reply?? {
                        Reply::Remaining(left) => replies.push(left),
                        Reply::SoldOut => declined += 1,
                    }
                }
                replies.sort_unstable();
                assert_eq!(replies, expected.collect::<Vec<_>>());
                assert_eq!(declined, requests - replies.len());
            }
            assert_eq!(pool.read("offer").await?, 0);
            io::Result::Ok(())
        })?;

    // The acknowledged zero must be present in the independent copy.
    ramdb_archive::restore(
        path("bucket"),
        path("copy"),
        None,
        &ramdb::Config::default(),
    )?;
    let mut copy = Objects::<Option<u32>>::open(path("copy"), path("new"))?;
    assert_eq!(copy.read("offer")?, Some(0));
    copy.finish()
}

#[test]
fn the_smaller_request_can_still_fit_after_a_rejection() -> io::Result<()> {
    let mut left = 3;
    for (n, reply) in [
        (2, Reply::Remaining(1)),
        (2, Reply::SoldOut),
        (1, Reply::Remaining(0)),
    ] {
        assert_eq!(
            apply(&mut left, Command::Reserve(NonZeroU32::new(n).unwrap()))?,
            reply
        );
    }
    Ok(())
}
