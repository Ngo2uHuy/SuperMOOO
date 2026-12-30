use crate::Database;
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use supermooo_core::{AppResult, now_ms, platform};

pub const MAX_FAQS: usize = 100;
pub const MAX_QUESTION: usize = 300;
pub const MAX_ANSWER: usize = 600;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Product {
    pub id: String,
    pub name: String,
    pub facts: String,
    pub script: String,
    pub clip_path: Option<String>,
    pub updated_at: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Faq {
    pub id: String,
    pub product_id: String,
    pub question: String,
    pub answer: String,
    pub clip_path: Option<String>,
    pub updated_at: i64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(tag = "action", content = "path", rename_all = "camelCase")]
pub enum Clip {
    #[default]
    Keep,
    Clear,
    Set(String),
}

impl Clip {
    fn value(&self) -> AppResult<Option<&str>> {
        match self {
            Self::Set(path) => {
                let path = path.trim();
                if path.is_empty() {
                    return Err("Chưa có đường dẫn clip.".into());
                }
                Ok(Some(path))
            }
            _ => Ok(None),
        }
    }
}

fn product(row: &Row<'_>) -> rusqlite::Result<Product> {
    Ok(Product {
        id: row.get(0)?,
        name: row.get(1)?,
        facts: row.get(2)?,
        script: row.get(3)?,
        clip_path: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn faq(row: &Row<'_>) -> rusqlite::Result<Faq> {
    Ok(Faq {
        id: row.get(0)?,
        product_id: row.get(1)?,
        question: row.get(2)?,
        answer: row.get(3)?,
        clip_path: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

const PRODUCTS: &str = "SELECT id,name,facts,script,clip_path,updated_at FROM live_product";
const FAQS: &str = "SELECT id,product_id,question,answer,clip_path,updated_at FROM live_faq";

pub struct Store(pub Database);

impl Store {
    pub fn products(&self) -> AppResult<Vec<Product>> {
        let cx = self.0.open()?;
        let mut query = cx.prepare(&format!("{PRODUCTS} ORDER BY updated_at DESC, id"))?;
        Ok(query.query_map([], product)?.collect::<Result<_, _>>()?)
    }

    pub fn product(&self, id: &str) -> AppResult<Product> {
        self.0
            .open()?
            .query_row(&format!("{PRODUCTS} WHERE id=?"), [id], product)
            .optional()?
            .ok_or_else(|| "Không tìm thấy sản phẩm.".into())
    }

    pub fn save_product(&self, row: &Product, clip: &Clip) -> AppResult<Product> {
        let name = row.name.trim();
        if name.is_empty() {
            return Err("Nhập tên sản phẩm.".into());
        }
        let id = if row.id.is_empty() {
            platform::new_id()?
        } else {
            row.id.clone()
        };
        self.0.open()?.execute(
            "INSERT INTO live_product(id,name,facts,script,clip_path,updated_at) VALUES(?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,facts=excluded.facts,script=excluded.script,updated_at=excluded.updated_at, \
             clip_path=CASE WHEN ?7 THEN live_product.clip_path ELSE excluded.clip_path END",
            params![id, name, row.facts.trim(), row.script.trim(), clip.value()?, now_ms(), matches!(clip, Clip::Keep)],
        )?;
        self.product(&id)
    }

    pub fn remove_product(&self, id: &str) -> AppResult<bool> {
        Ok(self
            .0
            .open()?
            .execute("DELETE FROM live_product WHERE id=?", [id])?
            == 1)
    }

    pub fn faqs(&self, product_id: &str) -> AppResult<Vec<Faq>> {
        let cx = self.0.open()?;
        let mut query = cx.prepare(&format!(
            "{FAQS} WHERE product_id=? ORDER BY updated_at DESC, id"
        ))?;
        Ok(query
            .query_map([product_id], faq)?
            .collect::<Result<_, _>>()?)
    }

    pub fn save_faq(&self, row: &Faq, clip: &Clip) -> AppResult<Faq> {
        let question = truncate(row.question.trim(), MAX_QUESTION);
        let answer = truncate(row.answer.trim(), MAX_ANSWER);
        if question.is_empty() || answer.is_empty() {
            return Err("Nhập đủ câu hỏi và câu trả lời.".into());
        }
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = if row.id.is_empty() {
            if count(&tx, &row.product_id)? >= MAX_FAQS {
                return Err("Sản phẩm đã đủ 100 FAQ.".into());
            }
            platform::new_id()?
        } else {
            if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM live_faq WHERE id=? AND product_id=?)",
                params![row.id, row.product_id],
                |row| row.get::<_, bool>(0),
            )? {
                return Err("FAQ không thuộc sản phẩm đã chọn.".into());
            }
            row.id.clone()
        };
        let changed = tx.execute(
            "INSERT INTO live_faq(id,product_id,question,answer,clip_path,updated_at) VALUES(?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(id) DO UPDATE SET question=excluded.question,answer=excluded.answer,updated_at=excluded.updated_at, \
             clip_path=CASE WHEN ?7 THEN live_faq.clip_path ELSE excluded.clip_path END WHERE live_faq.product_id=excluded.product_id",
            params![id, row.product_id, question, answer, clip.value()?, now_ms(), matches!(clip, Clip::Keep)],
        )?;
        if changed != 1 {
            return Err("FAQ không thuộc sản phẩm đã chọn.".into());
        }
        let saved = tx.query_row(
            &format!("{FAQS} WHERE id=? AND product_id=?"),
            params![id, row.product_id],
            faq,
        )?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn remove_faq(&self, product_id: &str, id: &str) -> AppResult<bool> {
        Ok(self.0.open()?.execute(
            "DELETE FROM live_faq WHERE id=? AND product_id=?",
            [id, product_id],
        )? == 1)
    }

    pub fn import_faqs(&self, product_id: &str, lines: &str) -> AppResult<(usize, usize)> {
        let parsed: Vec<_> = lines
            .lines()
            .filter_map(|line| {
                let (question, answer) = line.split_once('|')?;
                let question = truncate(question.trim(), MAX_QUESTION);
                let answer = truncate(answer.trim(), MAX_ANSWER);
                (!question.is_empty() && !answer.is_empty()).then_some((question, answer))
            })
            .take(MAX_FAQS)
            .collect();
        if parsed.is_empty() {
            return Err("Mỗi dòng FAQ cần có dạng câu hỏi | câu trả lời.".into());
        }
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let remaining = MAX_FAQS.saturating_sub(count(&tx, product_id)?);
        if remaining == 0 {
            return Err("Sản phẩm đã đủ 100 FAQ.".into());
        }
        let added = remaining.min(parsed.len());
        for (question, answer) in parsed.iter().take(added) {
            tx.execute(
                "INSERT INTO live_faq(id,product_id,question,answer,updated_at) VALUES(?,?,?,?,?)",
                params![platform::new_id()?, product_id, question, answer, now_ms()],
            )?;
        }
        tx.commit()?;
        Ok((added, parsed.len()))
    }
}

fn count(cx: &rusqlite::Connection, product_id: &str) -> AppResult<usize> {
    let count: i64 = cx.query_row(
        "SELECT count(*) FROM live_faq WHERE product_id=?",
        [product_id],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(count)?)
}

pub fn truncate(text: &str, limit: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= limit
        })
        .collect()
}
