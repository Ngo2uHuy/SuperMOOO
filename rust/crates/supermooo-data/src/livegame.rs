use crate::Database;
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use supermooo_core::{AppResult, now_ms, platform};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub incense: i64,
    pub prayers: i64,
    pub likes: i64,
    pub simulated: bool,
}

impl Session {
    pub fn new(simulated: bool) -> AppResult<Self> {
        Ok(Self {
            id: platform::new_id()?,
            started_at: now_ms(),
            ended_at: None,
            incense: 0,
            prayers: 0,
            likes: 0,
            simulated,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Donor {
    pub user_id: String,
    pub nickname: String,
    pub coins: i64,
}

#[derive(Clone)]
pub struct Store(pub Database);

impl Store {
    pub fn save(&self, session: &Session, donors: &[(String, Donor)]) -> AppResult<()> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO livegame_session(id,started_at,ended_at,incense,prayers,likes,simulated) VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET ended_at=COALESCE(excluded.ended_at,livegame_session.ended_at),incense=MAX(excluded.incense,livegame_session.incense),prayers=MAX(excluded.prayers,livegame_session.prayers),likes=MAX(excluded.likes,livegame_session.likes)",params![session.id,session.started_at,session.ended_at,session.incense,session.prayers,session.likes,session.simulated])?;
        if !session.simulated {
            let mut write=tx.prepare("INSERT INTO livegame_donor(session_id,user_id,nickname,coins,day) VALUES(?,?,?,?,?) ON CONFLICT(session_id,user_id,day) DO UPDATE SET nickname=excluded.nickname,coins=MAX(excluded.coins,livegame_donor.coins)")?;
            for (day, donor) in donors {
                write.execute(params![
                    session.id,
                    donor.user_id,
                    donor.nickname,
                    donor.coins,
                    day
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn top(&self, since: &str) -> AppResult<Vec<Donor>> {
        let cx = self.0.open_read_only()?;
        let mut query=cx.prepare("SELECT d.user_id,MAX(d.nickname),SUM(d.coins) AS coins FROM livegame_donor d JOIN livegame_session s ON s.id=d.session_id WHERE d.day>=? AND s.simulated=0 GROUP BY d.user_id ORDER BY coins DESC,d.user_id LIMIT 50")?;
        Ok(query
            .query_map([since], |r| {
                Ok(Donor {
                    user_id: r.get(0)?,
                    nickname: r.get(1)?,
                    coins: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
}
