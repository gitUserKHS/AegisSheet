//! Example workbooks for the app's Examples menu, the benchmark and the tests: Sales (typed
//! columns, Decimal128, units), Logistics (physical units), Employees (a column meant to be
//! encrypted), Functions (everyday Excel functions) and 대시보드 (formatting, conditional
//! formats, a filter, dynamic arrays and a chart).

use crate::present::{Area, AutoFilter, CellStyle, Chart, ChartKind, CondRule, HAlign, Pen};
use crate::unit::Unit;
use crate::value::{CellCoord, StrongType};
use crate::workbook::Workbook;

fn at(r: u64, c: u32) -> CellCoord {
    CellCoord::new(r, c)
}

fn sheet(wb: &mut Workbook, name: &str, cols: &[(&str, StrongType, &str, u32)]) {
    let _ = wb.add_sheet(name);
    let sh = wb.sheet_mut(name).expect("sample sheet");
    for (i, (n, ty, unit, w)) in cols.iter().enumerate() {
        let c = sh.column_mut(i as u32);
        c.name = n.to_string();
        c.ty = *ty;
        c.unit = if unit.is_empty() { None } else { Unit::parse(unit) };
        if *w > 0 {
            c.width_px = *w;
        }
    }
}

fn put(wb: &mut Workbook, s: &str, r: u64, c: u32, text: &str) {
    let _ = wb.set(s, at(r, c), text);
}

/// The showcase workbook the C++ app shipped as "예제 통합 문서".
pub fn demo_workbook() -> Workbook {
    use StrongType::*;
    let mut wb = Workbook::empty();
    sheet(
        &mut wb,
        "Sales",
        &[
            ("OrderCode", String, "", 0),
            ("Region", String, "", 0),
            ("Qty", Double, "kg", 0),
            ("UnitPrice", Decimal128, "KRW/kg", 0),
            ("Revenue", Decimal128, "KRW", 0),
            ("Tax", Decimal128, "KRW", 0),
            ("OrderDate", IsoDate, "", 0),
        ],
    );
    let rows = [
        ("00101", "Seoul", "120", "15000.25", "2026-11-01"),
        ("00102", "Busan", "85", "18200.50", "2026-11-03"),
        ("00103", "Seoul", "200", "14500.10", "2026-11-07"),
        ("00104", "Incheon", "500 g", "22000.00", "2026-11-12"),
        ("1-2", "Busan", "60", "19000.00", "2026-11-18"),
    ];
    for (r, (code, reg, qty, price, date)) in rows.iter().enumerate() {
        let r = r as u64;
        let n = r + 1;
        put(&mut wb, "Sales", r, 0, code);
        put(&mut wb, "Sales", r, 1, reg);
        put(&mut wb, "Sales", r, 2, qty);
        put(&mut wb, "Sales", r, 3, price);
        put(&mut wb, "Sales", r, 4, &format!("=C{n}*D{n}"));
        put(&mut wb, "Sales", r, 5, &format!("=E{n}*0.1"));
        put(&mut wb, "Sales", r, 6, date);
    }
    for (c, t) in [(0, "TOTAL"), (1, "ALL"), (2, "=SUM(C1:C5)"), (4, "=SUM(E1:E5)"), (5, "=SUM(F1:F5)")] {
        put(&mut wb, "Sales", 5, c, t);
    }

    sheet(&mut wb, "Logistics", &[("Route", String, "", 0), ("Distance", Double, "m", 0), ("Duration", Double, "s", 0), ("Speed", Double, "m/s", 0)]);
    for (r, (route, d, t)) in [("Seoul-Busan", "325 km", "2.5 h"), ("Incheon-Pangyo", "42 km", "45 min")].iter().enumerate() {
        let r = r as u64;
        put(&mut wb, "Logistics", r, 0, route);
        put(&mut wb, "Logistics", r, 1, d);
        put(&mut wb, "Logistics", r, 2, t);
        put(&mut wb, "Logistics", r, 3, &format!("=B{0}/C{0}", r + 1));
    }

    sheet(&mut wb, "Employees", &[("EmpID", String, "", 0), ("Name", String, "", 0), ("Region", String, "", 0), ("Salary", Decimal128, "KRW", 0)]);
    for (r, (id, name, reg)) in [("0001", "Alice Kim", "Seoul"), ("0002", "Bob Park", "Busan")].iter().enumerate() {
        put(&mut wb, "Employees", r as u64, 0, id);
        put(&mut wb, "Employees", r as u64, 1, name);
        put(&mut wb, "Employees", r as u64, 2, reg);
    }

    sheet(
        &mut wb,
        "Functions",
        &[("A", Any, "", 120), ("B", Any, "", 100), ("C", Any, "", 100), ("D", Any, "", 100), ("E", Any, "", 260), ("F", Any, "", 180)],
    );
    for (c, t) in ["품목", "분류", "단가", "수량"].iter().enumerate() {
        put(&mut wb, "Functions", 0, c as u32, t);
    }
    let items = [("사과", "과일", "1200"), ("배", "과일", "2500"), ("우유", "유제품", "1800"), ("치즈", "유제품", "4300"), ("당근", "채소", "900")];
    for (i, (a, b, c)) in items.iter().enumerate() {
        let r = i as u64 + 1;
        put(&mut wb, "Functions", r, 0, a);
        put(&mut wb, "Functions", r, 1, b);
        put(&mut wb, "Functions", r, 2, c);
        put(&mut wb, "Functions", r, 3, &(3 + i * 2).to_string());
    }
    let demos = [
        ("VLOOKUP 치즈 단가", "=VLOOKUP(\"치즈\",A2:C6,3,FALSE)"),
        ("XLOOKUP 우유 분류", "=XLOOKUP(\"우유\",A2:A6,B2:B6,\"없음\")"),
        ("INDEX/MATCH 당근", "=INDEX(C2:C6,MATCH(\"당근\",A2:A6,0))"),
        ("과일 단가 합 SUMIFS", "=SUMIFS(C2:C6,B2:B6,\"과일\")"),
        ("과일 품목 수", "=COUNTIF(B2:B6,\"과일\")"),
        ("2000원 이상 합계", "=SUMIF(C2:C6,\">=2000\")"),
        ("평균 단가 (반올림)", "=ROUND(AVERAGE(C2:C6),0)"),
        ("텍스트 결합", "=A2&\" / \"&TEXT(C2,\"#,##0\")&\"원\""),
        ("글자 수 (한글)", "=LEN(\"안녕하세요\")"),
        ("날짜 계산", "=DATE(2026,12,31)-DATE(2026,1,1)"),
        ("오류 처리", "=IFERROR(1/0,\"0으로 나눔\")"),
    ];
    for (i, (label, f)) in demos.iter().enumerate() {
        put(&mut wb, "Functions", i as u64, 4, label);
        put(&mut wb, "Functions", i as u64, 5, f);
    }
    put(&mut wb, "Functions", 12, 4, "매출 합계 SUMPRODUCT");
    put(&mut wb, "Functions", 12, 5, "=SUMPRODUCT(C2:C6,D2:D6)");

    let d = "대시보드";
    let widths = [70, 80, 80, 70, 110, 30, 80, 110, 30, 90];
    let cols: Vec<(std::string::String, u32)> = widths.iter().enumerate().map(|(i, w)| (crate::value::col_name(i as u32), *w)).collect();
    let spec: Vec<(&str, StrongType, &str, u32)> = cols.iter().map(|(n, w)| (n.as_str(), Any, "", *w)).collect();
    sheet(&mut wb, d, &spec);
    for (c, t) in ["월", "지역", "제품", "수량", "매출"].iter().enumerate() {
        put(&mut wb, d, 0, c as u32, t);
    }
    let regions = ["서울", "부산", "대구"];
    let products = ["노트북", "모니터", "키보드", "마우스"];
    let prices = [1_450_000, 320_000, 89_000, 35_000];
    for i in 0..12u64 {
        let r = i + 1;
        let p = (i % 4) as usize;
        put(&mut wb, d, r, 0, &format!("{}월", i / 4 + 1));
        put(&mut wb, d, r, 1, regions[((i * 5 + 1) % 3) as usize]);
        put(&mut wb, d, r, 2, products[p]);
        put(&mut wb, d, r, 3, &((i * 7) % 9 + 1).to_string());
        put(&mut wb, d, r, 4, &format!("=D{}*{}", r + 1, prices[p]));
    }
    put(&mut wb, d, 0, 6, "지역");
    put(&mut wb, d, 0, 7, "매출 합계");
    put(&mut wb, d, 1, 6, "=SORT(UNIQUE(B2:B13))");
    for k in 1..=3u64 {
        put(&mut wb, d, k, 7, &format!("=SUMIF($B$2:$B$13,G{},$E$2:$E$13)", k + 1));
    }
    put(&mut wb, d, 0, 9, "매출순 제품");
    put(&mut wb, d, 1, 9, "=SORTBY(C2:C13,E2:E13,-1)");
    {
        let look = &mut wb.sheet_mut(d).expect("dashboard").look;
        let pen = |rgb: u32| [Pen { pattern: 1, rgb: Some(rgb) }; 4];
        let header = CellStyle {
            bold: true,
            fill_color: Some(0x0F766E),
            font_color: Some(0xFFFFFF),
            align: HAlign::Center,
            borders: 15,
            pens: pen(0x0D5E58),
            ..Default::default()
        };
        let grid = CellStyle { borders: 15, pens: pen(0xCBD5E1), ..Default::default() };
        let mut paint = |a: CellCoord, b: CellCoord, f: &dyn Fn(&mut CellStyle)| {
            for r in a.row..=b.row {
                for c in a.col..=b.col {
                    let mut st = look.styles.get(at(r, c)).cloned().unwrap_or_default();
                    f(&mut st);
                    look.styles.set(at(r, c), st);
                }
            }
        };
        let hdr = |s: &mut CellStyle| *s = header.clone();
        let grd = |s: &mut CellStyle| {
            s.borders = grid.borders;
            s.pens = grid.pens;
        };
        paint(at(0, 0), at(0, 4), &hdr);
        paint(at(0, 6), at(0, 7), &hdr);
        paint(at(0, 9), at(0, 9), &hdr);
        paint(at(1, 0), at(12, 4), &grd);
        paint(at(1, 6), at(3, 7), &grd);
        paint(at(1, 9), at(12, 9), &grd);
        paint(at(1, 4), at(12, 4), &|s| s.num_format = "#,##0".into());
        paint(at(1, 7), at(3, 7), &|s| {
            s.num_format = "₩#,##0".into();
            s.bold = true;
        });
        let rev = Area::new(at(1, 4), at(12, 4));
        look.cond_rules.push(CondRule::highlight(
            rev,
            ">=2500000",
            CellStyle { fill_color: Some(0xDCFCE7), font_color: Some(0x166534), bold: true, ..Default::default() },
        ));
        look.cond_rules.push(CondRule::highlight(rev, "<200000", CellStyle { fill_color: Some(0xFEE2E2), font_color: Some(0xB91C1C), ..Default::default() }));
        look.filter = Some(AutoFilter { header_row: 0, c0: 0, c1: 4, ..Default::default() });
        let mut ch = Chart::new(ChartKind::Column, Area::new(at(0, 6), at(3, 7)), at(14, 0));
        ch.title = "지역별 매출".into();
        ch.width = 520;
        ch.height = 280;
        ch.labels = true;
        ch.legend = false;
        look.charts.push(ch);
    }
    wb.recalc();
    wb.dirty = false;
    wb
}

/// A sheet of `rows` generated numbers (1.5 … 1500 KRW) with SUM/AVERAGE/MIN/MAX over them.
pub fn add_big_sheet(wb: &mut Workbook, name: &str, rows: u64) -> Result<(), String> {
    if wb.sheet(name).is_some() {
        wb.delete_sheet(name)?;
    }
    wb.add_sheet(name)?;
    let sh = wb.sheet_mut(name).ok_or("sheet")?;
    for (i, (n, w)) in [("Metric", 140), ("Total", 160), ("Avg", 140), ("Min", 120), ("Max", 120)].iter().enumerate() {
        let c = sh.column_mut(i as u32);
        c.name = n.to_string();
        c.ty = StrongType::Double;
        c.unit = Unit::parse("KRW");
        c.width_px = *w;
    }
    let unit = Some(std::sync::Arc::new(Unit::parse("KRW").unwrap_or_default()));
    for i in 0..rows {
        let v = ((i % 1000) + 1) as f64 * 1.5;
        sh.put_value(at(i, 0), format!("{v} KRW"), crate::value::Value::Double(v, unit.clone()));
    }
    let end = rows.max(1);
    for (c, f) in [(1, "SUM"), (2, "AVERAGE"), (3, "MIN"), (4, "MAX")] {
        sh.put_formula(at(0, c), &format!("={f}(A1:A{end})"));
    }
    wb.recalc();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_workbook_computes() {
        let wb = demo_workbook();
        let v = |s: &str, a: &str| wb.value_a1(s, a).display();
        assert_eq!(v("Sales", "A1"), "00101");
        assert_eq!(v("Sales", "A5"), "1-2");
        assert_eq!(v("Functions", "F1"), "4300");
        assert_eq!(v("Functions", "F6"), "6800");
        assert_eq!(v("대시보드", "G2"), "대구");
        assert!(wb.value_a1("Logistics", "D1").unit().is_some());
        assert_eq!(wb.sheet("대시보드").unwrap().look.charts.len(), 1);
        let mut wb = wb;
        add_big_sheet(&mut wb, "Big", 1000).unwrap();
        assert_eq!(wb.value_a1("Big", "B1").display().split(' ').next(), Some("750750"));
    }
}
