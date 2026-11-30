//! Scratch read-only inspector for the scanner cache (pools + token symbols).
//! Usage: cargo run -p mev-scout-cli --example cacheq -- <db> [hex-token...]
//! Maintenance flags: --clear-pools, --fail-running-windows
#![allow(clippy::expect_used, clippy::unwrap_used)]
use rusqlite::Connection;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let db = args.next().expect("usage: cacheq <db> [hex-token...]");
    let db_arg = db.clone();
    let clear = std::env::args().any(|a| a == "--clear-pools");
    let fail_running = std::env::args().any(|a| a == "--fail-running-windows");
    let require_complete = std::env::args().any(|a| a == "--require-complete");
    let require_cursor = std::env::args()
        .position(|arg| arg == "--require-cursor")
        .and_then(|index| std::env::args().nth(index + 1))
        .and_then(|value| value.parse::<i64>().ok());
    let conn = if clear || fail_running {
        let c = Connection::open(&db_arg)?;
        if clear {
            let _ = c.execute("DELETE FROM pool_dex", []);
        }
        if fail_running {
            c.execute(
                "UPDATE scan_window SET state = 'failed' WHERE state = 'running'",
                [],
            )?;
        }
        c
    } else {
        Connection::open_with_flags(db_arg, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
    };
    let pools: i64 = conn.query_row("SELECT COUNT(*) FROM pool_info", [], |r| r.get(0))?;
    let named: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pool_info WHERE dex_name IS NOT NULL AND dex_name <> ''",
        [],
        |r| r.get(0),
    )?;
    let tokens: i64 = conn.query_row("SELECT COUNT(*) FROM token_symbols", [], |r| r.get(0))?;
    let enriched: i64 = conn.query_row(
        "SELECT COUNT(*) FROM token_symbols WHERE name IS NOT NULL OR icon_url IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    println!("pools={pools} pools_with_dex_name={named} tokens={tokens} enriched={enriched}");
    if let Ok(mut stmt) = conn.prepare(
        "SELECT (SELECT COUNT(*) FROM pool_identity), \
                (SELECT COUNT(*) FROM quoteable_pool_scope), \
                (SELECT COUNT(*) FROM simulation_ready_pool_scope), \
                (SELECT COUNT(*) FROM execution_ready_pool_scope)",
    ) {
        if let Ok(row) = stmt.query_row([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        }) {
            println!(
                "master={} quoteable_scopes={} simulation_scopes={} execution_scopes={}",
                row.0, row.1, row.2, row.3
            );
        }
    }
    let mut max_cursor_block = 0i64;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT source, scan_type, subject, request_kind, cursor_block, head_hash \
         FROM scan_cursor ORDER BY source, scan_type, subject, request_kind",
    ) {
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        });
        if let Ok(rows) = rows {
            for row in rows.flatten() {
                if let Some(block) = row.4 {
                    max_cursor_block = max_cursor_block.max(block);
                }
                println!(
                    "cursor {:?} {:?} {:?} {:?} block={:?} hash={:?}",
                    row.0, row.1, row.2, row.3, row.4, row.5
                );
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT state, coverage, COUNT(*) FROM scan_window GROUP BY state, coverage ORDER BY state, coverage",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        }) {
            for row in rows.flatten() {
                println!("window_state {} {} {}", row.0, row.1, row.2);
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT from_block, to_block, state, coverage FROM scan_window \
         WHERE state <> 'complete' ORDER BY from_block, to_block",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for row in rows.flatten() {
                println!("incomplete_window {}..{} {} {}", row.0, row.1, row.2, row.3);
            }
        }
    }
    if let Some(required) = require_cursor {
        if max_cursor_block < required {
            anyhow::bail!("cursor {max_cursor_block} is below required {required}");
        }
    }
    if require_complete {
        let incomplete: i64 = conn.query_row(
            "SELECT COUNT(*) FROM scan_window WHERE state IN ('running', 'partial')",
            [],
            |row| row.get(0),
        )?;
        if incomplete > 0 {
            anyhow::bail!("{incomplete} scan window(s) remain running or partial");
        }
    }
    let mut stmt = conn.prepare(
        "SELECT dex_name, COUNT(*) FROM pool_info WHERE dex_name IS NOT NULL GROUP BY dex_name ORDER BY 2 DESC LIMIT 20",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        println!("dex {:?} x {}", r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
    }
    for tok in args {
        let raw = tok.trim_start_matches("0x").to_ascii_lowercase();
        if raw.len() != 40 {
            continue;
        }
        let bytes = (0..20)
            .map(|i| u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()?;
        let row = conn.query_row(
            "SELECT symbol, decimals, name, icon_url FROM token_symbols WHERE address = ?1",
            [&bytes],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i32>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        );
        println!("token 0x{raw}: {row:?}");
    }
    Ok(())
}
