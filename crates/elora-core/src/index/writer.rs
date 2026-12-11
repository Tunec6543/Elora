//! Single-owner SQLite write actor.
//!
//! The actor owns the only write connection on its dedicated thread. Callers submit database
//! operations and receive their typed result; the connection is never exposed to the caller.
//! [`IndexWriter`] is a cheap, cloneable handle: the thread ends, and its connection closes, when
//! the last handle is dropped. Every write of [`Index`](super::Index) goes through it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use rusqlite::Connection;

use crate::{Error, Result};

type Operation = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

enum Command {
    Execute(Operation),
}

const COMMAND_QUEUE_CAPACITY: usize = 64;

/// What the caller of [`IndexWriter::call_with_events`] receives from the actor thread.
enum Message<E, T> {
    /// An event and the channel the caller uses to say that its handler has returned.
    Event(E, SyncSender<()>),
    Done(Result<T>),
}

/// Serializes all write operations through one connection owned by one thread.
///
/// Clones share the same actor. The bounded queue applies backpressure instead of allowing an
/// unbounded number of pending database operations.
#[derive(Clone)]
pub(crate) struct IndexWriter {
    inner: Arc<Inner>,
}

struct Inner {
    sender: Option<SyncSender<Command>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for IndexWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IndexWriter")
            .finish_non_exhaustive()
    }
}

impl IndexWriter {
    /// Starts the writer thread and transfers exclusive ownership of `connection`
    /// to it. The connection must already have its pragmas and migrations applied.
    pub(crate) fn start(connection: Connection) -> Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Command>(COMMAND_QUEUE_CAPACITY);
        let thread = thread::Builder::new()
            .name("elora-index-writer".to_owned())
            .spawn(move || {
                // This is the only place the connection is accessed after start().
                let mut connection = connection;
                while let Ok(command) = receiver.recv() {
                    match command {
                        Command::Execute(operation) => {
                            // A faulty command must not silently kill the actor and
                            // strand all subsequent callers waiting for responses.
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                operation(&mut connection);
                            }));
                        }
                    }
                }
            })
            .map_err(Error::from)?;

        Ok(Self {
            inner: Arc::new(Inner {
                sender: Some(sender),
                thread: Some(thread),
            }),
        })
    }

    /// Whether both handles belong to the same actor.
    #[cfg(test)]
    pub(crate) fn same_actor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn submit(&self, command: Command) -> Result<()> {
        self.inner
            .sender
            .as_ref()
            .ok_or_else(|| Error::System("index writer thread has stopped".into()))?
            .send(command)
            .map_err(|_| Error::System("index writer thread has stopped".into()))
    }

    /// Runs one operation on the actor thread and returns its typed result.
    ///
    /// The closure is `Send + 'static` because it is transferred to the actor.
    /// It receives a temporary mutable borrow of the connection; callers cannot
    /// retain or move the connection out of the actor. A panic inside the operation is
    /// turned into an error; the connection (and any open transaction guard) is unwound normally.
    pub(crate) fn call<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.submit(Command::Execute(Box::new(move |connection| {
            let result = run_guarded(|| operation(connection));
            let _ = response_sender.send(result);
        })))?;

        response_receiver
            .recv()
            .map_err(|_| Error::System("index writer dropped a command response".into()))?
    }

    /// Like [`call`](Self::call), but the operation can also emit events (progress) while it runs.
    ///
    /// The events are delivered to `on_event` on the *calling* thread, in order, before the result
    /// is returned, so a caller can keep using non-`'static` sinks. Delivery is synchronous: the
    /// operation is paused in `emit` until `on_event` has returned, exactly as if the handler had
    /// been called on the actor thread. A handler that cancels a job therefore takes effect at the
    /// operation's next check, and a slow handler slows the operation down.
    pub(crate) fn call_with_events<E, T, F>(
        &self,
        operation: F,
        mut on_event: impl FnMut(E),
    ) -> Result<T>
    where
        E: Send + 'static,
        T: Send + 'static,
        F: FnOnce(&mut Connection, &(dyn Fn(E) + Sync)) -> Result<T> + Send + 'static,
    {
        let (message_sender, message_receiver) = mpsc::channel::<Message<E, T>>();
        let events = message_sender.clone();
        self.submit(Command::Execute(Box::new(move |connection| {
            let emit = move |event: E| {
                let (acknowledge, acknowledged) = mpsc::sync_channel::<()>(0);
                if events.send(Message::Event(event, acknowledge)).is_ok() {
                    let _ = acknowledged.recv();
                }
            };
            let result = run_guarded(|| operation(connection, &emit));
            let _ = message_sender.send(Message::Done(result));
        })))?;

        loop {
            match message_receiver.recv() {
                Ok(Message::Event(event, acknowledge)) => {
                    on_event(event);
                    let _ = acknowledge.send(());
                }
                Ok(Message::Done(result)) => return result,
                Err(_) => {
                    return Err(Error::System(
                        "index writer dropped a command response".into(),
                    ));
                }
            }
        }
    }
}

fn run_guarded<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(operation)).unwrap_or_else(|_| {
        Err(Error::System(
            "index writer command panicked; database connection retained".into(),
        ))
    })
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Dropping the last sender also ends the receive loop. Do not send a
        // separate shutdown command: the bounded queue may already be full.
        drop(self.sender.take());
        if let Some(thread) = self.thread.take() {
            // A handle dropped by the actor thread itself cannot join itself.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::ThreadId;

    fn writer() -> IndexWriter {
        IndexWriter::start(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn owns_and_uses_the_connection_on_a_dedicated_thread() {
        let caller = thread::current().id();
        let writer = writer();

        let owner: ThreadId = writer
            .call(|connection| {
                connection.execute_batch("CREATE TABLE actor_probe (value INTEGER)")?;
                Ok(thread::current().id())
            })
            .unwrap();

        assert_ne!(caller, owner);
        assert_eq!(
            writer
                .call(|connection| {
                    let count: i64 = connection.query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE name = 'actor_probe'",
                        [],
                        |row| row.get(0),
                    )?;
                    Ok(count)
                })
                .unwrap(),
            1
        );
    }

    #[test]
    fn serializes_commands_in_submission_order() {
        let writer = writer();
        writer
            .call(|connection| {
                connection.execute_batch(
                    "CREATE TABLE ordered_values (value INTEGER NOT NULL);
                     INSERT INTO ordered_values VALUES (1);",
                )?;
                Ok(())
            })
            .unwrap();
        writer
            .call(|connection| {
                connection.execute("INSERT INTO ordered_values VALUES (?1)", [2_i64])?;
                Ok(())
            })
            .unwrap();

        let values = writer
            .call(|connection| {
                let mut statement =
                    connection.prepare("SELECT value FROM ordered_values ORDER BY value")?;
                let rows = statement
                    .query_map([], |row| row.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .unwrap();

        assert_eq!(values, vec![1, 2]);
    }

    #[test]
    fn returns_database_errors_to_the_caller() {
        let writer = writer();
        let error = writer
            .call(|connection| {
                connection.execute_batch("INSERT INTO table_that_does_not_exist VALUES (1)")?;
                Ok(())
            })
            .unwrap_err();

        assert!(matches!(error, Error::Database(_)));
    }

    #[test]
    fn dropping_the_actor_joins_its_thread() {
        let writer = writer();
        writer
            .call(|connection| {
                connection.execute_batch("CREATE TABLE shutdown_probe (value INTEGER)")?;
                Ok(())
            })
            .unwrap();
        drop(writer);
    }

    #[test]
    fn clones_share_one_actor_and_the_last_drop_closes_the_connection() {
        let first = writer();
        let second = first.clone();
        let thread_of = |writer: &IndexWriter| writer.call(|_| Ok(thread::current().id())).unwrap();
        assert_eq!(thread_of(&first), thread_of(&second));
        drop(first);
        // The actor is still alive for the remaining handle.
        assert!(second.call(|_| Ok(())).is_ok());
        drop(second);
    }

    #[test]
    fn a_panicking_command_is_an_error_and_the_actor_survives() {
        let writer = writer();
        let error = writer
            .call::<(), _>(|connection| {
                connection.execute_batch("CREATE TABLE panic_probe (value INTEGER)")?;
                panic!("boom");
            })
            .unwrap_err();
        assert!(matches!(error, Error::System(_)), "{error:?}");
        // The statement before the panic was executed; the actor still answers.
        let tables: i64 = writer
            .call(|connection| {
                Ok(connection.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'panic_probe'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(tables, 1);
    }

    #[test]
    fn a_panic_inside_a_transaction_rolls_it_back() {
        let writer = writer();
        writer
            .call(|connection| {
                connection.execute_batch("CREATE TABLE rollback_probe (value INTEGER)")?;
                Ok(())
            })
            .unwrap();
        let _ = writer.call::<(), _>(|connection| {
            let transaction = connection.transaction()?;
            transaction.execute("INSERT INTO rollback_probe VALUES (1)", [])?;
            panic!("boom");
        });
        let rows: i64 = writer
            .call(|connection| {
                Ok(connection
                    .query_row("SELECT COUNT(*) FROM rollback_probe", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn events_reach_the_caller_in_order_before_the_result() {
        let writer = writer();
        let mut seen = Vec::new();
        let result = writer
            .call_with_events(
                |_, emit| {
                    for value in 0..5_u32 {
                        emit(value);
                    }
                    Ok("done")
                },
                |event| seen.push((event, thread::current().id())),
            )
            .unwrap();
        assert_eq!(result, "done");
        assert_eq!(
            seen.iter().map(|(value, _)| *value).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        let caller = thread::current().id();
        assert!(seen.iter().all(|(_, thread)| *thread == caller));
    }

    #[test]
    fn an_error_after_events_still_arrives_with_the_events_delivered() {
        let writer = writer();
        let mut count = 0;
        let error = writer
            .call_with_events::<u8, (), _>(
                |_, emit| {
                    emit(1);
                    emit(2);
                    Err(Error::Cancelled)
                },
                |_| count += 1,
            )
            .unwrap_err();
        assert!(matches!(error, Error::Cancelled));
        assert_eq!(count, 2);
    }
}
