use crate::db::{self, DbPool};
use hbb_common::{log, ResultType};
use sqlx::Row;

// Peer registry storage. SQLite file (db_v2.sqlite3) by default;
// when PostgreSQL is configured the peer table lives in the same
// PostgreSQL database as the account tables (see crate::db).

#[derive(Clone)]
pub struct Database {
    pool: DbPool,
}

#[derive(Default)]
pub struct Peer {
    pub guid: Vec<u8>,
    pub id: String,
    pub uuid: Vec<u8>,
    pub pk: Vec<u8>,
    pub user: Option<Vec<u8>>,
    pub info: String,
    pub status: Option<i64>,
}

impl Database {
    pub async fn new(url: &str) -> ResultType<Database> {
        let n: u32 = crate::common::get_arg_or("MAX_DATABASE_CONNECTIONS", "1".to_owned())
            .parse()
            .unwrap_or(1);
        log::debug!("MAX_DATABASE_CONNECTIONS={}", n);
        let pool = if db::is_pg() {
            db::connect(n.max(1))
                .await
                .map_err(|e| hbb_common::anyhow::anyhow!(e))?
        } else {
            if !std::path::Path::new(url).exists() {
                std::fs::File::create(url).ok();
            }
            db::connect_sqlite(url, false, true, n.max(1))
                .await
                .map_err(|e| hbb_common::anyhow::anyhow!(e))?
        };
        let db = Database { pool };
        db.create_tables().await?;
        Ok(db)
    }

    async fn create_tables(&self) -> ResultType<()> {
        for stmt in [
            "create table if not exists peer (\
                guid blob primary key not null, \
                id varchar(100) not null, \
                uuid blob not null, \
                pk blob not null, \
                created_at datetime not null default(current_timestamp), \
                user blob, \
                status tinyint, \
                note varchar(300), \
                info text not null\
            ) without rowid",
            "create unique index if not exists index_peer_id on peer (id)",
            "create index if not exists index_peer_user on peer (user)",
            "create index if not exists index_peer_created_at on peer (created_at)",
            "create index if not exists index_peer_status on peer (status)",
        ] {
            db::query(stmt).execute(&self.pool).await?;
        }
        Ok(())
    }

    pub async fn get_peer(&self, id: &str) -> ResultType<Option<Peer>> {
        let row = db::query("select guid, id, uuid, pk, user, status, info from peer where id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| Peer {
            guid: r.try_get("guid").unwrap_or_default(),
            id: r.try_get("id").unwrap_or_default(),
            uuid: r.try_get("uuid").unwrap_or_default(),
            pk: r.try_get("pk").unwrap_or_default(),
            user: r.try_get("user").unwrap_or_default(),
            status: r.try_get("status").unwrap_or_default(),
            info: r.try_get("info").unwrap_or_default(),
        }))
    }

    pub async fn insert_peer(
        &self,
        id: &str,
        uuid: &[u8],
        pk: &[u8],
        info: &str,
    ) -> ResultType<Vec<u8>> {
        let guid = uuid::Uuid::new_v4().as_bytes().to_vec();
        db::query("insert into peer(guid, id, uuid, pk, info) values(?, ?, ?, ?, ?)")
            .bind(&guid)
            .bind(id)
            .bind(uuid)
            .bind(pk)
            .bind(info)
            .execute(&self.pool)
            .await?;
        Ok(guid)
    }

    pub async fn update_pk(
        &self,
        guid: &Vec<u8>,
        id: &str,
        pk: &[u8],
        info: &str,
    ) -> ResultType<()> {
        db::query("update peer set id=?, pk=?, info=? where guid=?")
            .bind(id)
            .bind(pk)
            .bind(info)
            .bind(guid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use hbb_common::tokio;
    #[test]
    fn test_insert() {
        insert();
    }

    #[tokio::main(flavor = "multi_thread")]
    async fn insert() {
        let db = super::Database::new("test.sqlite3").await.unwrap();
        let mut jobs = vec![];
        for i in 0..10000 {
            let cloned = db.clone();
            let id = i.to_string();
            let a = tokio::spawn(async move {
                let empty_vec = Vec::new();
                cloned
                    .insert_peer(&id, &empty_vec, &empty_vec, "")
                    .await
                    .unwrap();
            });
            jobs.push(a);
        }
        for i in 0..10000 {
            let cloned = db.clone();
            let id = i.to_string();
            let a = tokio::spawn(async move {
                cloned.get_peer(&id).await.unwrap();
            });
            jobs.push(a);
        }
        hbb_common::futures::future::join_all(jobs).await;
    }
}
