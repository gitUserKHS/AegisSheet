//! Deterministic mutation fuzzing of every parser that reads untrusted input (the successor of
//! the C++ `aegis_fuzz`): each target gets seed inputs, flipped, cut, repeated and spliced bytes
//! from a fixed-seed PRNG, and must return a value or an error without panicking. Set
//! `AEGIS_FUZZ_ITERATIONS` for a longer run; a failure prints the target, the round and the input.

use aegis_core::{fx::FxTable, json::Json, regex::Regex, samples, sql, CellCoord, Workbook};
use aegis_io::{aegis, csv, deflate, jsonl, xlsx, xml, zip};
use aegis_security::guard::ZipLimits;
use aegis_security::KeyStore;
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

const SPICE: &[&[u8]] = &[
    b"\x00",
    b"\xFF\xFE",
    b"\"",
    b"'",
    b"\\",
    b"<",
    b">",
    b"&#0;",
    b"]]>",
    b"{",
    b"[",
    b":",
    b",",
    b"=",
    b"((((",
    b"$",
    b"!",
    b"\n",
    b"\r\n",
    b"9999999999999999999",
    b"-0",
    b"1e308",
    b"\xED\xA0\x80",
];

fn mutate(rng: &mut Rng, seed: &[u8], seeds: &[Vec<u8>]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..1 + rng.below(6) {
        let len = v.len();
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len);
                v[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                v[i] = rng.next() as u8;
            }
            2 if len > 0 => {
                let i = rng.below(len);
                let n = rng.below((len - i).min(64)) + 1;
                v.drain(i..i + n);
            }
            3 => {
                let i = rng.below(len + 1);
                let s = SPICE[rng.below(SPICE.len())];
                v.splice(i..i, s.iter().copied());
            }
            4 if len > 0 => {
                let i = rng.below(len);
                let n = rng.below((len - i).min(32)) + 1;
                let chunk: Vec<u8> = v[i..i + n].to_vec();
                for _ in 0..1 + rng.below(8) {
                    v.splice(i..i, chunk.iter().copied());
                }
            }
            5 if len > 0 => v.truncate(rng.below(len)),
            _ => {
                let other = &seeds[rng.below(seeds.len())];
                if !other.is_empty() {
                    let a = rng.below(other.len());
                    let b = a + rng.below(other.len() - a);
                    let i = rng.below(len + 1);
                    v.splice(i..i, other[a..b].iter().copied());
                }
            }
        }
    }
    v.truncate(1 << 20);
    v
}

fn iterations() -> usize {
    std::env::var("AEGIS_FUZZ_ITERATIONS").ok().and_then(|v| v.parse().ok()).unwrap_or(300)
}

fn run(name: &str, seed: u64, seeds: Vec<Vec<u8>>, target: impl Fn(&[u8])) {
    let mut rng = Rng(seed | 1);
    let mut failure = None;
    for round in 0..iterations() {
        let input = if round < seeds.len() {
            seeds[round].clone()
        } else {
            let pick = rng.below(seeds.len());
            mutate(&mut rng, &seeds[pick], &seeds)
        };
        if catch_unwind(AssertUnwindSafe(|| target(&input))).is_err() {
            failure = Some((round, input));
            break;
        }
    }
    if let Some((round, input)) = failure {
        panic!("fuzz target '{name}' panicked in round {round} on input {:?}", String::from_utf8_lossy(&input));
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn json_and_jsonl() {
    let seeds = vec![
        br#"{"a":[1,2.5,"x",true,null,{"b":-3e5}],"c":"\u00e9 \ud800"}"#.to_vec(),
        "{\"한글\":\"값\",\"n\":[0.1,1e-9]}".as_bytes().to_vec(),
        b"[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]".to_vec(),
        b"{\"user\":{\"id\":7,\"tags\":[\"a\"]},\"amt\":19.99}\n{\"user\":{\"id\":\"00123\"}}\nnot json\n".to_vec(),
    ];
    run("json", 11, seeds.clone(), |b| {
        let _ = Json::parse(&text(b)).map(|j| j.dump());
    });
    run("jsonl", 12, seeds, |b| {
        let mut wb = Workbook::new();
        let _ = jsonl::import(&mut wb, "J", std::io::Cursor::new(b), &jsonl::ImportOptions::default());
    });
}

#[test]
fn csv_and_sql() {
    let seeds = vec![
        b"name,qty,price\nkim,3,1.50\n\"lee, j\",\"4\",=1+1\n".to_vec(),
        b"\xEF\xBB\xBFa;b\r\n1;2\r\n".to_vec(),
        b"x,y\n1,2\n3,4\n,\n\"unterminated\n".to_vec(),
    ];
    run("csv", 21, seeds, |b| {
        let mut wb = Workbook::new();
        if csv::import(&mut wb, "t", b, &csv::ImportOptions::default()).is_ok() {
            let _ = csv::export(&wb, "t", true, true);
        }
    });
    let mut wb = Workbook::new();
    wb.add_sheet("t").unwrap();
    for (i, (k, v)) in [("a", "1"), ("b", "2.5"), ("a", "x")].iter().enumerate() {
        wb.set("t", CellCoord::new(i as u64, 0), k).unwrap();
        wb.set("t", CellCoord::new(i as u64, 1), v).unwrap();
    }
    let q = vec![
        b"SELECT A, SUM(B) AS s FROM t WHERE B > 1 AND (A = 'a' OR A LIKE '%b%') GROUP BY A ORDER BY s DESC LIMIT 5".to_vec(),
        b"SELECT * FROM t WHERE ISNUMERIC(B) AND TRY_CAST(B AS DECIMAL) >= 2".to_vec(),
    ];
    run("sql", 22, q, |b| {
        let _ = sql::execute(&wb, &text(b), &sql::SqlOptions::default());
    });
}

#[test]
fn formulas_regex_and_rates() {
    let seeds = vec![
        b"=SUM(A1:B3)*2+IF(A1>0,\"y\",\"n\")".to_vec(),
        b"=LET(x,A1:A3,f,LAMBDA(v,v*2),SUM(f(x)))".to_vec(),
        b"=XLOOKUP(\"k\",Data!A:A,Data!B:C,\"none\")&TEXT(NOW(),\"yyyy-mm-dd\")".to_vec(),
        b"=ODE.SOLVE(\"dx/dt=-x\",\"x=1\",1,0.1,\"RK4\")".to_vec(),
        b"=Sales[Revenue]+[@Qty]*{1,2;3,4}".to_vec(),
    ];
    run("formula-parse", 31, seeds.clone(), |b| {
        let _ = aegis_core::formula::parser::parse_formula(&text(b));
    });
    let mut base = Workbook::new();
    base.add_sheet("Data").unwrap();
    for r in 0..3 {
        base.set("Data", CellCoord::new(r, 0), &format!("{}", r + 1)).unwrap();
    }
    run("cell-input", 32, seeds, |b| {
        let mut wb = base.clone();
        if wb.set("Data", CellCoord::new(5, 3), &text(b)).is_ok() {
            wb.recalc();
        }
    });
    let re = vec![br"^ORD-\d{6}$".to_vec(), b"(a|b)*c{2,5}[^x-z]+".to_vec(), br"[\w.]+@[a-z]+\.(com|kr)".to_vec()];
    run("regex", 33, re, |b| {
        if let Ok(r) = Regex::new(&text(b)) {
            let _ = r.full_match("ORD-123456") || r.search(&"ab".repeat(200));
        }
    });
    let fx = vec!["기준일 2026-01-31\n2026-01-31 USD KRW 1350.25\n2026-01-30 EUR USD 1.08\n".as_bytes().to_vec()];
    run("fx-table", 34, fx, |b| {
        let _ = FxTable::parse_text(&text(b)).map(|t| t.to_text());
    });
}

#[test]
fn containers() {
    let demo = samples::demo_workbook();
    let ks = KeyStore::new();
    let xlsx_bytes = xlsx::export(&demo, &xlsx::ExportOptions::default()).unwrap().0;
    let v3 = aegis::to_bytes(&demo, &ks, aegis::Version::V3).unwrap();
    let v2 = aegis::to_bytes(&demo, &ks, aegis::Version::V2).unwrap();
    run("xlsx", 41, vec![xlsx_bytes.clone()], |b| {
        let _ = xlsx::import(b, &xlsx::ImportOptions::default());
    });
    run("aegis", 42, vec![v3, v2], |b| {
        let mut ks = KeyStore::new();
        let _ = aegis::load_bytes(b, &mut ks);
    });
    let lim = ZipLimits { max_uncompressed_bytes: 16 << 20, max_compression_ratio: 200.0, max_entries: 1000 };
    run("zip", 43, vec![xlsx_bytes], |b| {
        if let Ok(entries) = zip::unpack(b, &lim) {
            for e in entries.iter().filter(|e| e.name.ends_with(".xml")) {
                let s = text(&e.data);
                let mut r = xml::Reader::new(&s);
                while let Some(Ok(_)) = r.next() {}
            }
        }
    });
    // each XML part of the workbook mutated and zipped again, so the parsers behind the CRC
    // check see the damage
    let mut book = demo.clone();
    book.add_sheet("Data").unwrap();
    for (r, (k, v)) in [("Region", "Amount"), ("North", "10"), ("South", "7"), ("North", "5")].iter().enumerate() {
        book.set("Data", CellCoord::new(r as u64, 0), k).unwrap();
        book.set("Data", CellCoord::new(r as u64, 1), v).unwrap();
    }
    let _ = book.create_pivot(
        "Pivot",
        aegis_core::pivot::PivotTable {
            name: String::new(),
            source_sheet: "Data".into(),
            source: aegis_core::present::Area::new(CellCoord::new(0, 0), CellCoord::new(3, 1)),
            names_as_titles: false,
            output: aegis_core::present::Area::cell(CellCoord::new(0, 0)),
            group_col: 0,
            value_col: 1,
            op: aegis_core::pivot::PivotOp::Sum,
            caption: String::new(),
            more: Default::default(),
        },
    );
    let rich = xlsx::export(&book, &xlsx::ExportOptions::default()).unwrap().0;
    let parts = zip::unpack(&rich, &lim).unwrap();
    for (k, part) in parts.iter().enumerate().filter(|(_, e)| e.name.ends_with(".xml") || e.name.ends_with(".rels") || e.name.ends_with(".vml")) {
        let name = part.name.clone();
        run(&format!("xlsx part {name}"), 100 + k as u64, vec![part.data.clone()], |b| {
            let entries: Vec<(&str, &[u8])> = parts.iter().map(|e| (e.name.as_str(), if e.name == name { b } else { e.data.as_slice() })).collect();
            if let Ok(z) = zip::pack(&entries, &[]) {
                let _ = xlsx::import(&z, &xlsx::ImportOptions::default());
            }
        });
    }
    let data = b"AegisSheet AegisSheet AegisSheet 0123456789".repeat(40);
    run("inflate", 44, vec![deflate::deflate(&data), deflate::deflate(b"")], |b| {
        let _ = deflate::inflate(b, 1 << 20);
    });
    let x = vec![
        b"<?xml version=\"1.0\"?><a x=\"1&amp;2\"><b>t&lt;</b><![CDATA[<z>]]><!-- c --></a>".to_vec(),
        b"<!DOCTYPE x [<!ENTITY e \"1\">]><x>&e;</x>".to_vec(),
    ];
    run("xml", 45, x, |b| {
        let s = text(b);
        let mut r = xml::Reader::new(&s);
        let mut n = 0;
        while let Some(Ok(_)) = r.next() {
            n += 1;
            if n > 100_000 {
                break;
            }
        }
    });
}
