use crate::Database;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use supermooo_core::{
    AppResult,
    jobs::{JobRequest, JobSnapshot, JobStatus},
    now_ms,
};

#[derive(Clone, Debug)]
pub struct ClaimedJob {
    pub id: String,
    pub job_type: String,
    pub title: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub priority: i32,
}

#[derive(Clone)]
pub struct JobRepository {
    database: Database,
}

impl JobRepository {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn steps(&self, job_id: &str) -> AppResult<Vec<supermooo_core::pipelines::JobStepRecord>> {
        use supermooo_core::pipelines::JobStepRecord;
        let connection = self.database.open_read_only()?;
        let mut query=connection.prepare("SELECT idx,step_id,kind,status,cloud_billed,attempts,state_json,error,started_at,finished_at FROM job_step WHERE job_id=?1 ORDER BY idx")?;
        let rows = query.query_map([job_id], |row| {
            Ok(JobStepRecord {
                idx: row.get::<_, u32>(0)? as usize,
                step_id: row.get(1)?,
                kind: row.get(2)?,
                status: row.get(3)?,
                cloud_billed: row.get(4)?,
                attempts: row.get(5)?,
                state_json: row.get(6)?,
                error: row.get(7)?,
                started_at: row.get(8)?,
                finished_at: row.get(9)?,
            })
        })?;
        rows.map(|row| Ok(row?)).collect()
    }
    pub fn upsert_step(
        &self,
        job_id: &str,
        step: &supermooo_core::pipelines::JobStepRecord,
    ) -> AppResult<()> {
        if step.attempts < 0
            || ![
                "Queued",
                "Running",
                "Succeeded",
                "Failed",
                "Cancelled",
                "WaitingManualRetry",
            ]
            .contains(&step.status.as_str())
        {
            return Err("Trạng thái hoặc số lần thử bước pipeline không hợp lệ.".into());
        }
        let now = now_ms();
        let terminal = ["Succeeded", "Failed", "Cancelled", "WaitingManualRetry"]
            .contains(&step.status.as_str());
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO job_step(job_id,idx,step_id,kind,status,cloud_billed,attempts,state_json,error,started_at,finished_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(job_id,idx) DO UPDATE SET step_id=excluded.step_id,kind=excluded.kind,status=excluded.status,cloud_billed=excluded.cloud_billed,attempts=excluded.attempts,state_json=excluded.state_json,error=excluded.error,started_at=CASE WHEN excluded.status='Running' THEN excluded.started_at ELSE job_step.started_at END,finished_at=excluded.finished_at",params![job_id,i64::try_from(step.idx)?,step.step_id,step.kind,step.status,step.cloud_billed,step.attempts,step.state_json,step.error,step.started_at.unwrap_or(now),if terminal{Some(now)}else{None}])?;
        let interrupted_billing = step.cloud_billed && step.status != "Succeeded";
        tx.execute("UPDATE job SET payload_json=json_set(payload_json,'$.manualRetryOnInterrupted',json(?2)),updated_at=?3 WHERE id=?1 AND status='Running'",params![job_id,if interrupted_billing{"true"}else{"false"},now])?;
        tx.commit()?;
        Ok(())
    }
    pub fn has_running_cloud_step(&self, job_id: &str) -> AppResult<bool> {
        Ok(self.database.open_read_only()?.query_row("SELECT EXISTS(SELECT 1 FROM job_step WHERE job_id=?1 AND cloud_billed=1 AND status='Running')",[job_id],|row|row.get(0))?)
    }
    pub fn restart_supported(&self, id: &str, types: &[String]) -> AppResult<bool> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed=tx.execute("UPDATE job SET status='Queued',progress=0,message=NULL,error=NULL,result_json=NULL,finished_at=NULL,not_before=NULL,payload_json=json_set(payload_json,'$.manualRetryOnInterrupted',json('false')),max_attempts=MAX(max_attempts,attempts+1),updated_at=?2 WHERE id=?1 AND type IN ('rust.youtube','rust.review','rust.reup') AND status IN ('Failed','Cancelled','WaitingManualRetry') AND type IN (SELECT value FROM json_each(?3))",params![id,now_ms(),serde_json::to_string(types)?])?==1;
        if changed {
            tx.execute("DELETE FROM job_step WHERE job_id=?1", [id])?;
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn insert(&self, id: &str, request: &JobRequest) -> AppResult<()> {
        Self::insert_on(&self.database.open()?, id, request)
    }

    pub fn insert_on(
        connection: &rusqlite::Connection,
        id: &str,
        request: &JobRequest,
    ) -> AppResult<()> {
        if request.max_attempts < 1 {
            return Err("Số lần thử phải từ 1 trở lên.".into());
        }
        let now = now_ms();
        connection.execute(
            "INSERT INTO job(id,type,title,lane,status,priority,payload_json,max_attempts,owner,created_at,updated_at,parent_id,not_before) \
             VALUES (?1,?2,?3,?4,'Queued',?5,?6,?7,?8,?9,?9,?10,?11)",
            params![id, request.job_type, request.title, request.lane.as_str(), request.priority,
                request.payload.to_string(), request.max_attempts, request.owner, now, request.parent_id, request.not_before],
        )?;
        Ok(())
    }

    pub fn list(&self, owner: Option<&str>, limit: usize) -> AppResult<Vec<JobSnapshot>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(
            "SELECT id,type,title,status,progress,message,error,attempts,created_at,finished_at,result_json,owner \
             FROM job WHERE (?1 IS NULL OR owner=?1) ORDER BY created_at DESC LIMIT ?2"
        )?;
        let rows = statement.query_map(params![owner, limit.min(1000) as i64], |row| {
            Ok(JobSnapshot {
                id: row.get(0)?,
                job_type: row.get(1)?,
                title: row.get(2)?,
                status: row.get(3)?,
                progress: row.get(4)?,
                message: row.get(5)?,
                error: row.get(6)?,
                attempts: row.get(7)?,
                created_at: row.get(8)?,
                finished_at: row.get(9)?,
                result_json: row.get(10)?,
                owner: row.get(11)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_status(
        &self,
        id: &str,
        status: JobStatus,
        error: Option<&str>,
        result: Option<&Value>,
    ) -> AppResult<()> {
        let now = now_ms();
        let terminal = matches!(
            status,
            JobStatus::Succeeded
                | JobStatus::Failed
                | JobStatus::Cancelled
                | JobStatus::WaitingManualRetry
        );
        self.database.open()?.execute(
            "UPDATE job SET status=?2,progress=CASE WHEN ?2='Succeeded' THEN 1.0 ELSE progress END,error=?3,result_json=COALESCE(?4,result_json), \
             attempts=attempts+CASE WHEN ?2='Running' THEN 1 ELSE 0 END, \
             started_at=CASE WHEN ?2='Running' THEN ?5 ELSE started_at END, \
             finished_at=CASE WHEN ?6 THEN ?5 ELSE NULL END,updated_at=?5 WHERE id=?1",
            params![
                id,
                status.as_str(),
                error,
                result.map(Value::to_string),
                now,
                terminal
            ],
        )?;
        Ok(())
    }
    pub fn snapshot(&self, id: &str) -> AppResult<Option<JobSnapshot>> {
        Ok(self.database.open_read_only()?.query_row("SELECT id,type,title,status,progress,message,error,attempts,created_at,finished_at,result_json,owner FROM job WHERE id=?1",[id],|row|Ok(JobSnapshot {
            id:row.get(0)?,job_type:row.get(1)?,title:row.get(2)?,status:row.get(3)?,progress:row.get(4)?,message:row.get(5)?,error:row.get(6)?,attempts:row.get(7)?,created_at:row.get(8)?,finished_at:row.get(9)?,result_json:row.get(10)?,owner:row.get(11)?,
        })).optional()?)
    }

    pub fn progress(&self, id: &str, fraction: f64, message: &str) -> AppResult<()> {
        if !fraction.is_finite() {
            return Err("Tiến độ không hợp lệ.".into());
        }
        self.database.open()?.execute(
            "UPDATE job SET progress=CASE WHEN ?2<0 THEN progress ELSE ?2 END,message=?3,updated_at=?4 WHERE id=?1 AND status='Running'",
            params![id, fraction, message, now_ms()],
        )?;
        Ok(())
    }

    pub fn payload(&self, id: &str) -> AppResult<Option<Value>> {
        let json: Option<String> = self
            .database
            .open_read_only()?
            .query_row("SELECT payload_json FROM job WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        json.map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }

    pub fn claim_next(
        &self,
        lane: supermooo_core::jobs::JobLane,
        max_priority: i32,
    ) -> AppResult<Option<ClaimedJob>> {
        self.claim(lane, max_priority, None)
    }
    pub fn claim_supported(
        &self,
        lane: supermooo_core::jobs::JobLane,
        max_priority: i32,
        types: &[String],
    ) -> AppResult<Option<ClaimedJob>> {
        self.claim(lane, max_priority, Some(types))
    }
    fn claim(
        &self,
        lane: supermooo_core::jobs::JobLane,
        max_priority: i32,
        types: Option<&[String]>,
    ) -> AppResult<Option<ClaimedJob>> {
        let now = now_ms();
        let types = types.map(serde_json::to_string).transpose()?;
        let connection = self.database.open()?;
        let row: Option<(String,String,String,String,i32,i32,i32)> = connection.query_row(
            "UPDATE job SET status='Running',attempts=attempts+1,error=NULL,finished_at=NULL,started_at=?1,updated_at=?1 \
             WHERE id=(SELECT id FROM job WHERE status='Queued' AND lane=?2 AND priority<=?3 AND (?4 IS NULL OR type IN (SELECT value FROM json_each(?4))) AND (not_before IS NULL OR not_before<=?1) \
             AND NOT EXISTS (SELECT 1 FROM job r WHERE r.status='Running' AND json_extract(r.payload_json,'$.concurrencyKey')=json_extract(job.payload_json,'$.concurrencyKey')) \
             ORDER BY priority,created_at,rowid LIMIT 1) RETURNING id,type,title,payload_json,attempts,max_attempts,priority",
            params![now,lane.as_str(),max_priority,types], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?))
        ).optional()?;
        row.map(
            |(id, job_type, title, payload, attempts, max_attempts, priority)| {
                Ok(ClaimedJob {
                    id,
                    job_type,
                    title,
                    payload: serde_json::from_str(&payload)?,
                    attempts,
                    max_attempts,
                    priority,
                })
            },
        )
        .transpose()
    }

    pub fn recover_interrupted(&self) -> AppResult<usize> {
        Ok(self.database.open()?.execute("UPDATE job SET updated_at=?1,status=CASE WHEN EXISTS (SELECT 1 FROM job_step s WHERE s.job_id=job.id AND s.cloud_billed=1 AND s.status='Running') THEN 'WaitingManualRetry' ELSE 'Queued' END WHERE status='Running'", [now_ms()])?)
    }
    pub fn recover_supported(&self, types: &[String]) -> AppResult<Vec<String>> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let types = serde_json::to_string(types)?;
        tx.execute("UPDATE job SET updated_at=?1,status=CASE WHEN json_extract(payload_json,'$.manualRetryOnInterrupted')=1 OR EXISTS (SELECT 1 FROM job_step s WHERE s.job_id=job.id AND s.cloud_billed=1 AND s.status='Running') THEN 'WaitingManualRetry' ELSE 'Queued' END WHERE status='Running' AND type IN (SELECT value FROM json_each(?2))",params![now_ms(),types])?;
        let ids = {
            let mut statement=tx.prepare("SELECT id FROM job WHERE status='Queued' AND type IN (SELECT value FROM json_each(?1))")?;
            statement
                .query_map([types], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?
        };
        tx.commit()?;
        Ok(ids)
    }
    pub fn cancel_queued(&self, id: &str, shutdown: bool) -> AppResult<bool> {
        Ok(self.database.open()?.execute(
            "UPDATE job SET status='Cancelled',finished_at=?2,updated_at=?2 WHERE id=?1 AND status='Queued'
             AND (NOT ?3 OR COALESCE(json_extract(payload_json,'$.preserveOnShutdown'),0)=0)",
            params![id,now_ms(),shutdown])?==1)
    }
    pub fn retry_supported(&self, id: &str, types: &[String]) -> AppResult<bool> {
        Ok(self.database.open()?.execute("UPDATE job SET status='Queued',progress=0,message=NULL,error=NULL,result_json=NULL,finished_at=NULL,not_before=NULL,updated_at=?2 WHERE id=?1 AND status IN ('Failed','Cancelled','WaitingManualRetry') AND type IN (SELECT value FROM json_each(?3))",params![id,now_ms(),serde_json::to_string(types)?])?==1)
    }

    pub fn requeue(&self, id: &str, not_before: i64, refund_attempt: bool) -> AppResult<()> {
        self.database.open()?.execute("UPDATE job SET status='Queued',error=NULL,finished_at=NULL,not_before=?2,attempts=MAX(0,attempts-?3),updated_at=?4 WHERE id=?1",params![id,not_before,if refund_attempt{1}else{0},now_ms()])?;
        Ok(())
    }
    pub fn defer(&self, id: &str, not_before: i64, reason: &str) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_ms();
        let changed = tx.execute(
            "UPDATE job SET status='Queued',error=?3,finished_at=NULL,not_before=?2,
             attempts=MAX(0,attempts-1),updated_at=?4 WHERE id=?1 AND status='Running'",
            params![id, not_before, reason, now],
        )?;
        if changed == 1 {
            tx.execute(
                "INSERT INTO job_event(job_id,at,level,message) VALUES(?1,?2,'info',?3)",
                params![id, now, reason],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
