//! Явные пользовательские wiki-страницы с локальным FTS и ссылками.

#![allow(missing_docs)]

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{now_millis, DbError, MemoryDb};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiPage {
    pub slug: String,
    pub title: String,
    pub body: String,
    pub source: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub links: Vec<String>,
    pub backlinks: Vec<String>,
}

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in title.trim().to_lowercase().chars() {
        if character.is_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }
    slug.chars().take(80).collect()
}

fn links_in(body: &str) -> Result<Vec<String>, DbError> {
    let mut links = std::collections::BTreeSet::new();
    let mut rest = body;
    while let Some(start) = rest.find("[[") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("]]") else {
            return Err(DbError::Logic("wiki-ссылка [[slug]] не закрыта".into()));
        };
        let slug = rest[..end].trim();
        if slug.is_empty()
            || slug.chars().count() > 80
            || !slug
                .chars()
                .all(|character| character.is_alphanumeric() || character == '-')
        {
            return Err(DbError::Logic(format!("некорректный wiki slug «{slug}»")));
        }
        links.insert(slug.to_lowercase());
        rest = &rest[end + 2..];
    }
    Ok(links.into_iter().collect())
}

impl MemoryDb {
    pub fn save_wiki_page(
        &self,
        title: &str,
        body: &str,
        source: &str,
    ) -> Result<WikiPage, DbError> {
        let title = title.trim();
        let body = body.trim();
        let source = source.trim();
        let slug = slugify(title);
        if slug.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control) {
            return Err(DbError::Logic(
                "заголовок wiki некорректен (1–160 символов)".into(),
            ));
        }
        if body.is_empty()
            || body.chars().count() > 100_000
            || body.chars().any(|character| character == '\0')
        {
            return Err(DbError::Logic(
                "текст wiki должен занимать 1–100000 символов".into(),
            ));
        }
        if source.is_empty() || source.chars().count() > 512 || source.chars().any(char::is_control)
        {
            return Err(DbError::Logic("provenance wiki некорректен".into()));
        }
        let links = links_in(body)?;
        let now = now_millis();
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO wiki_pages(slug, title, body, source, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(slug) DO UPDATE SET title=excluded.title, body=excluded.body,
                    source=excluded.source, updated_ms=excluded.updated_ms",
                params![slug, title, body, source, now],
            )?;
            tx.execute("DELETE FROM wiki_links WHERE source_slug = ?1", [&slug])?;
            for target in &links {
                tx.execute(
                    "INSERT INTO wiki_links(source_slug, target_slug) VALUES (?1, ?2)",
                    params![slug, target],
                )?;
            }
            tx.commit()?;
            let (stored_slug, stored_title, stored_body, stored_source, created_ms, updated_ms) = conn.query_row(
                "SELECT slug, title, body, source, created_ms, updated_ms FROM wiki_pages WHERE slug = ?1",
                [&slug],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?, row.get::<_, i64>(5)?)),
            )?;
            let links = query_slugs(conn, "SELECT target_slug FROM wiki_links WHERE source_slug = ?1 ORDER BY target_slug", &stored_slug)?;
            let backlinks = query_slugs(conn, "SELECT source_slug FROM wiki_links WHERE target_slug = ?1 ORDER BY source_slug", &stored_slug)?;
            Ok(WikiPage { slug: stored_slug, title: stored_title, body: stored_body,
                source: stored_source, created_ms, updated_ms, links, backlinks })
        })
    }

    pub fn wiki_page(&self, slug: &str) -> Result<Option<WikiPage>, DbError> {
        let slug = slug.trim().to_lowercase();
        self.with_conn(|conn| {
            let row: Option<(String, String, String, String, i64, i64)> = conn.query_row(
                "SELECT slug, title, body, source, created_ms, updated_ms FROM wiki_pages WHERE slug = ?1",
                [&slug],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            ).optional()?;
            let Some((slug, title, body, source, created_ms, updated_ms)) = row else { return Ok(None); };
            let links = query_slugs(conn, "SELECT target_slug FROM wiki_links WHERE source_slug = ?1 ORDER BY target_slug", &slug)?;
            let backlinks = query_slugs(conn, "SELECT source_slug FROM wiki_links WHERE target_slug = ?1 ORDER BY source_slug", &slug)?;
            Ok(Some(WikiPage { slug, title, body, source, created_ms, updated_ms, links, backlinks }))
        })
    }

    pub fn search_wiki_pages(&self, query: &str, limit: usize) -> Result<Vec<WikiPage>, DbError> {
        let terms = query
            .split_whitespace()
            .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
            .collect::<Vec<_>>();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let query = terms.join(" ");
        let slugs = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT p.slug FROM wiki_pages_fts f JOIN wiki_pages p ON p.rowid=f.rowid
                 WHERE wiki_pages_fts MATCH ?1 ORDER BY bm25(wiki_pages_fts), p.updated_ms DESC LIMIT ?2",
            )?;
            let rows = statement.query_map(params![query, limit.clamp(1, 100) as i64], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        slugs
            .into_iter()
            .map(|slug| {
                self.wiki_page(&slug)?
                    .ok_or_else(|| DbError::Logic("результат wiki-поиска исчез".into()))
            })
            .collect()
    }

    pub fn delete_wiki_page(&self, slug: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM wiki_pages WHERE slug = ?1",
                [slug.trim().to_lowercase()],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }
}

fn query_slugs(conn: &rusqlite::Connection, sql: &str, slug: &str) -> Result<Vec<String>, DbError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map([slug], |row| row.get(0))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_pages_are_explicit_searchable_and_have_backlinks() {
        let db = MemoryDb::open_in_memory().unwrap();
        let home = db
            .save_wiki_page("Дом", "Моя [[работа]] и личные заметки.", "user")
            .unwrap();
        let work = db
            .save_wiki_page("Работа", "Проект IXI.", "memory:42")
            .unwrap();
        assert_eq!(home.slug, "дом");
        assert_eq!(home.links, vec!["работа"]);
        assert_eq!(
            db.wiki_page(&work.slug).unwrap().unwrap().backlinks,
            vec!["дом"]
        );
        assert_eq!(
            db.search_wiki_pages("проект", 10).unwrap()[0].slug,
            "работа"
        );
        assert!(db.delete_wiki_page("дом").unwrap());
        assert!(db
            .wiki_page("работа")
            .unwrap()
            .unwrap()
            .backlinks
            .is_empty());
    }

    #[test]
    fn wiki_rejects_broken_or_invalid_links_and_does_not_fake_targets() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db
            .save_wiki_page("Страница", "Ссылка [[bad slug]]", "user")
            .is_err());
        assert!(db
            .save_wiki_page("Страница", "Незакрытая [[ссылка", "user")
            .is_err());
        let page = db
            .save_wiki_page("Страница", "Ссылка [[несуществующая]]", "user")
            .unwrap();
        assert_eq!(page.links, vec!["несуществующая"]);
        assert!(db.wiki_page("несуществующая").unwrap().is_none());
    }
}
