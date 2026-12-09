//! Single-owner SQLite write actor.
//!
//! The actor owns the write connection on its dedicated thread. Callers submit
//! short database operations and receive their typed result; the connection is
//! never exposed to the caller. This module is introduced independently before
//! `Index` and the scan/volume APIs are migrated to it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use rusqlite::Connection;

use crate::{Error, Result};

type Operation = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

enum Command {
    Execute(Operation),
}

const COMMAND_QUEUE_CAPACITY: usize = 64;

/// Serializes all write operations through one connection owned by one thread.
///
/// `IndexWriter` is intentionally not `Clone`: the owning `Index` controls its
/// lifetime, while callers borrow it to submit commands. The bounded queue
/// applies backpressure instead of allowing an unbounded number of pending
/// database operations.
pub(crate) struct IndexWriter {
    sender: Option<SyncSender<Command>>,
    thread: Option<JoinHandle<()>>,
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
            sender: Some(sender),
            thread: Some(thread),
        })
    }

    /// Runs one operation on the actor thread and returns its typed result.
    ///
    /// The closure is `Send + 'static` because it is transferred to the actor.
    /// It receives a temporary mutable borrow of the connection; callers cannot
    /// retain or move the connection out of the actor.
    pub(crate) fn call<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        let command = Command::Execute(Box::new(move |connection| {
            let result =
                catch_unwind(AssertUnwindSafe(|| operation(connection))).unwrap_or_else(|_| {
                    Err(Error::System(
                        "index writer command panicked; database connection retained".into(),
                    ))
                });
            let _ = response_sender.send(result);
        }));

        self.sender
            .as_ref()
            .ok_or_else(|| Error::System("index writer thread has stopped".into()))?
            .send(command)
            .map_err(|_| Error::System("index writer thread has stopped".into()))?;

        response_receiver
            .recv()
            .map_err(|_| Error::System("index writer dropped a command response".into()))?
    }
}

impl Drop for IndexWriter {
    fn drop(&mut self) {
        // Dropping the last sender also ends the receive loop. Do not send a
        // separate shutdown command: the bounded queue may already be full.
        drop(self.sender.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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
}
