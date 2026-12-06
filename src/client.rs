use crate::{
    command::{Command, Control, ParseError, Queued},
    db::Db,
    error::Error,
    reply::Reply,
    store::ClientId,
};

/// What one connection remembers between commands: its id in the store, and the commands
/// it has queued since MULTI.
pub(crate) struct Client {
    id: ClientId,
    /// `Some` from MULTI until EXEC or DISCARD.
    transaction: Option<Transaction>,
}

#[derive(Default)]
struct Transaction {
    queued: Vec<Queued>,
    /// A command was refused while queueing (`ParseError::Refused`), so EXEC will discard
    /// the transaction instead of running it.
    refused: bool,
}

impl Client {
    pub(crate) async fn connect(db: &Db) -> Result<Self, Error> {
        Ok(Self {
            id: db.connect().await?,
            transaction: None,
        })
    }

    /// Lets the store forget the keys this client watches. Call it when the connection
    /// closes, or they would stay listed forever.
    pub(crate) async fn disconnect(self, db: &Db) -> Result<(), Error> {
        db.unwatch(self.id).await
    }

    /// Handles one command and returns its reply. Inside MULTI, most commands are only
    /// queued, and the reply says so.
    pub(crate) async fn handle(
        &mut self,
        db: &Db,
        name: &[u8],
        args: Vec<Vec<u8>>,
    ) -> Result<Reply, Error> {
        if let Some(control) = Control::from_name(name) {
            return self.control(db, control, args).await;
        }
        let parsed = Command::parse(name, args);
        let Some(transaction) = &mut self.transaction else {
            return match parsed {
                Ok(command) => db.execute(command).await,
                Err(error) => Ok(error.into_reply()),
            };
        };
        match parsed {
            Ok(command) => transaction.queued.push(Ok(command)),
            Err(ParseError::Invalid(reply)) => transaction.queued.push(Err(reply)),
            Err(ParseError::Refused(reply)) => {
                transaction.refused = true;
                return Ok(reply);
            }
        }
        Ok(Reply::Simple("QUEUED"))
    }

    async fn control(
        &mut self,
        db: &Db,
        control: Control,
        args: Vec<Vec<u8>>,
    ) -> Result<Reply, Error> {
        if let Err(reply) = control.check_args(&args) {
            // EXEC's own count error ends the transaction, even outside one, as in real
            // Redis. Any other is refused like an ordinary command's.
            if control == Control::Exec {
                return self.abort(db, exec_abort_because(reply)).await;
            }
            if let Some(transaction) = &mut self.transaction {
                transaction.refused = true;
            }
            return Ok(reply);
        }
        // None of these are queued, and none but the count errors above fail a transaction.
        match control {
            Control::Multi if self.transaction.is_some() => {
                Ok(error(b"ERR MULTI calls can not be nested"))
            }
            Control::Multi => {
                self.transaction = Some(Transaction::default());
                Ok(ok())
            }
            Control::Watch if self.transaction.is_some() => {
                Ok(error(b"ERR WATCH inside MULTI is not allowed"))
            }
            Control::Watch => {
                db.watch(self.id, args).await?;
                Ok(ok())
            }
            Control::Discard => match self.transaction.take() {
                None => Ok(error(b"ERR DISCARD without MULTI")),
                Some(_) => self.abort(db, ok()).await,
            },
            Control::Exec => match self.transaction.take() {
                None => Ok(error(b"ERR EXEC without MULTI")),
                Some(transaction) if transaction.refused => {
                    let reply =
                        error(b"EXECABORT Transaction discarded because of previous errors.");
                    self.abort(db, reply).await
                }
                // The store forgets the watched keys itself.
                Some(transaction) => db.exec(self.id, transaction.queued).await,
            },
        }
    }

    /// Drops the transaction, if any, and every watched key, then replies with `reply`.
    async fn abort(&mut self, db: &Db, reply: Reply) -> Result<Reply, Error> {
        self.transaction = None;
        db.unwatch(self.id).await?;
        Ok(reply)
    }
}

fn ok() -> Reply {
    Reply::Simple("OK")
}

fn error(message: &[u8]) -> Reply {
    Reply::Error(message.to_vec())
}

/// Real Redis quotes the error without its `ERR ` prefix.
fn exec_abort_because(reply: Reply) -> Reply {
    let mut message = b"EXECABORT Transaction discarded because of: ".to_vec();
    if let Reply::Error(error) = reply {
        message.extend_from_slice(error.strip_prefix(b"ERR ").unwrap_or(&error));
    }
    Reply::Error(message)
}
