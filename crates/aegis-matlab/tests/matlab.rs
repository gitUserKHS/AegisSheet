use aegis_core::changes::FileAccess;
use aegis_core::value::CellCoord;
use aegis_core::workbook::Workbook;
use aegis_matlab::{run, Session};

/// Runs a script that checks itself with `assert`.
fn ok(code: &str) -> String {
    let r = run(code, None, "", FileAccess::None);
    assert_eq!(r.error, None, "script failed:\n{code}\noutput:\n{}", r.output);
    r.output
}

fn err(code: &str) -> String {
    run(code, None, "", FileAccess::None).error.unwrap_or_else(|| panic!("expected an error:\n{code}"))
}

#[test]
fn reductions_over_all_elements() {
    ok(r#"
        x = [1 2;3 4];
        assert(isequal(sum(x), [4 6]) && isequal(sum(x,2), [3;7]))
        assert(sum(x,'all') == 10 && prod(x,'all') == 24)
        assert(mean(x,'all') == 2.5 && median(x,'all') == 2.5)
        assert(abs(std(x,0,'all') - sqrt(5/3)) < 1e-10)
        assert(max(x,[],'all') == 4 && min(x,[],'all') == 1)
        assert(sum([1 NaN;2 3],'all','omitnan') == 6)
        assert(sum([],'all') == 0)
    "#);
    assert!(err("sum([1 2],0)").contains("positive"));
    assert!(err("sum([1 2],-1)").contains("positive"));
    err("mean([1 2],'unknown')");
}

#[test]
fn matrices_and_indexing() {
    ok(r#"
        A = [1 2 3; 4 5 6; 7 8 10];
        assert(isequal(size(A), [3 3]))
        assert(A(2,3) == 6 && A(4) == 2 && A(end) == 10 && A(end,1) == 7)
        assert(isequal(A(:,2)', [2 5 8]))
        assert(isequal(A(2,:), [4 5 6]))
        assert(isequal(A(A > 5)', [7 8 6 10]))
        B = A; B(2,:) = [];
        assert(isequal(B, [1 2 3; 7 8 10]))
        v = 1:5; v(7) = 9;
        assert(isequal(v, [1 2 3 4 5 0 9]))
        v(v == 0) = [];
        assert(numel(v) == 6)
        C = zeros(2); C(:) = 1:4;
        assert(isequal(C, [1 3; 2 4]))
        assert(isequal([1 -2], [1, -2]) && isequal([1 - 2], -1))
        assert(isequal(A', [1 4 7; 2 5 8; 3 6 10]))
        assert(isequal([1 2; 3 4] * [5; 6], [17; 39]))
        assert(isequal([1 2; 3 4] .^ 2, [1 4; 9 16]))
        assert(isequal([1 2 3] + [10; 20], [11 12 13; 21 22 23]))
        assert(2^-1 == 0.5 && -2^2 == -4)
    "#);
    assert!(err("x = [1 2 3]; x(4)").contains("out of bounds"));
    assert!(err("[1 2] * [3 4]").contains("inner matrix dimensions"));
    assert!(err("y = undefined_thing + 1").contains("undefined_thing"));
}

#[test]
fn control_flow_functions_cells_structs() {
    let out = ok(r#"
        total = 0;
        for k = 1:100
            if mod(k, 2) == 0, continue, end
            total = total + k;
        end
        assert(total == 2500)
        n = 0;
        while true
            n = n + 1;
            if n >= 10, break; end
        end
        switch 'abc'
            case {'x', 'abc'}
                hit = 1;
            otherwise
                hit = 0;
        end
        assert(hit == 1)
        try
            error('my:id', 'bad %d', 7)
        catch e
            assert(strcmp(e.message, 'bad 7') && strcmp(e.identifier, 'my:id'))
        end
        [q, r] = divide(17, 5);
        assert(q == 3 && r == 2)
        assert(fact(5) == 120)
        f = @(x) x.^2 + n;
        assert(f(3) == 19)
        c = {1, 'two', [3 4]};
        assert(strcmp(c{2}, 'two') && numel(c{3}) == 2)
        c{end+1} = 4;
        assert(numel(c) == 4)
        s = struct('name', 'kim', 'score', 90);
        s.extra.level = 2;
        s.score = s.score + 5;
        assert(s.score == 95 && s.extra.level == 2 && isfield(s, 'name'))
        assert(isequal(cellfun(@length, {'a', 'bcd'}), [1 3]))
        sq = arrayfun(@(k) k^2, 1:4);
        assert(isequal(sq, [1 4 9 16]))
        names = cellfun(@(x) upper(x), {'a','b'}, 'UniformOutput', false);
        assert(strcmp(names{2}, 'B'))
        x = 5
        fprintf('%d squared is %d\n', 3, 9);
        function [q, r] = divide(a, b)
            q = floor(a / b);
            r = a - q * b;
        end
        function y = fact(k)
            if k <= 1
                y = 1;
            else
                y = k * fact(k - 1);
            end
        end
    "#);
    assert!(out.contains("x = 5") && out.contains("3 squared is 9"), "{out}");
}

#[test]
fn linear_algebra_and_numerics() {
    ok(r#"
        close_to = @(a, b) max(abs(a(:) - b(:))) < 1e-6;
        A = [4 1; 2 3];
        assert(close_to(A \ [1; 2], [0.1; 0.6]))
        assert(close_to(inv(A) * A, eye(2)))
        assert(abs(det(A) - 10) < 1e-12)
        assert(close_to(sort(eig(A)), [2; 5]))
        [V, D] = eig(A);
        assert(close_to(A * V, V * D))
        [V, D] = eig([2 1; 1 2]);
        assert(close_to(diag(D), [1; 3]) && close_to([2 1; 1 2] * V, V * D))
        z = eig([0 -1; 1 0]);
        assert(close_to(abs(z), [1; 1]) && ~isreal(z))
        [U, S, W] = svd([1 2; 3 4; 5 6]);
        assert(close_to(U * S * W', [1 2; 3 4; 5 6]) && close_to(U' * U, eye(3)))
        [Q, R] = qr([1 2; 3 4; 5 6]);
        assert(close_to(Q * R, [1 2; 3 4; 5 6]))
        [L, U] = lu([1 2; 3 4]);
        assert(close_to(L * U, [1 2; 3 4]))
        R = chol([4 2; 2 3]);
        assert(close_to(R' * R, [4 2; 2 3]))
        % least squares
        c = [ones(4,1) (1:4)'] \ [3; 5; 7; 9];
        assert(close_to(c, [1; 2]))
        A = [1 0 0; 0 1 0];
        B = [2 4; 3 5];
        assert(isequal(A \ B, [2 4; 3 5; 0 0]))
        assert(isequal(B' / A', [2 3 0; 4 5 0]))
        p = polyfit(0:3, [1 4 9 16], 2);
        assert(close_to(p, [1 2 1]) && abs(polyval(p, 4) - 25) < 1e-9)
        assert(close_to(sort(roots([1 -5 6])), [2; 3]))
        assert(isequal(conv([1 1], [1 -1]), [1 0 -1]))
        assert(close_to(interp1([1 2 3], [10 20 30], 2.5), 25))
        x = 0:5; assert(close_to(spline(x, x.^3, 2.5), 2.5^3))
        assert(abs(trapz(0:0.001:1, (0:0.001:1).^2) - 1/3) < 1e-6)
        assert(abs(integral(@(t) exp(-t.^2/2), -Inf, Inf) - sqrt(2*pi)) < 1e-8)
        assert(abs(fzero(@(t) t^2 - 2, 1) - sqrt(2)) < 1e-10)
        m = fminsearch(@(p) (p(1)-1)^2 + (p(2)+2)^2, [0 0]);
        assert(max(abs(m - [1 -2])) < 1e-4)
        assert(abs(fminbnd(@cos, 3, 4) - pi) < 1e-5)
        [t, y] = ode45(@(t, y) -2*y, [0 1], 1);
        assert(abs(y(end) - exp(-2)) < 1e-6 && t(end) == 1)
        [t, y] = ode45(@(t, y) [y(2); -y(1)], [0 pi/2 pi], [0; 1]);
        assert(isequal(size(y), [3 2]) && close_to(y(2,:), [1 0]))
        f = fft([1 0 0 0]);
        assert(close_to(abs(f), [1 1 1 1]))
        sig = [1 2 3 4];
        assert(close_to(real(ifft(fft(sig))), sig) && isreal(ifft(fft(sig))))
        assert(sqrt(-4) == 2i && abs(3 + 4i) == 5)
    "#);
}

#[test]
fn statistics_and_sets() {
    ok(r#"
        x = [2 4 4 4 5 5 7 9];
        assert(mean(x) == 5 && median(x) == 4.5 && mode(x) == 4)
        assert(abs(std(x, 1) - 2) < 1e-12 && abs(var(x) - 32/7) < 1e-12)
        assert(sum(x) == 40 && prod([1 2 3 4]) == 24)
        assert(isequal(cumsum([1 2 3]), [1 3 6]) && isequal(diff([1 4 9 16]), [3 5 7]))
        [m, i] = max([3 9 1]); assert(m == 9 && i == 2)
        assert(isequal(min([1 5; 3 2]), [1 2]) && isequal(max([1 5], 3), [3 5]))
        assert(isequal(sum([1 2; 3 4], 2), [3; 7]))
        assert(sum([]) == 0 && mean([1 NaN 3], 'omitnan') == 2)
        [s, idx] = sort([3 1 2], 'descend'); assert(isequal(s, [3 2 1]) && isequal(idx, [1 3 2]))
        [u, ia, ic] = unique([3 1 3 2]);
        assert(isequal(u, [1 2 3]) && isequal(ic', [3 1 3 2]))
        assert(isequal(intersect([1 2 3], [3 4 1]), [1 3]) && isequal(setdiff([5 1 2], [1]), [2 5]))
        [tf, loc] = ismember([2 9], [1 2 3]); assert(isequal(tf, [true false]) && isequal(loc, [2 0]))
        assert(isequal(find([0 1 0 1]), [2 4]))
        assert(isequal(accumarray([1; 2; 1], [10; 20; 30]), [40; 20]))
        C = corrcoef([1 2 3 4], [2 4 6 8]); assert(abs(C(1,2) - 1) < 1e-12)
        assert(isequal(histcounts([1 2 2 3 3 3], [1 2 3 4]), [1 2 3]))
        assert(prctile([1 2 3 4 5], 50) == 3)
    "#);
}

#[test]
fn text_functions() {
    ok(r#"
        assert(strcmp(num2str(pi), '3.1416'))
        assert(strcmp(sprintf('%.2f|%5s|%-3d|', 3.14159, 'ab', 7), '3.14|   ab|7  |'))
        assert(str2double('2.5') == 2.5 && isnan(str2double('abc')))
        parts = strsplit('a,b,c', ',');
        assert(numel(parts) == 3 && strcmp(strjoin(parts, '-'), 'a-b-c'))
        assert(strcmp(upper('abc'), 'ABC') && strcmp(strtrim('  x '), 'x'))
        assert(strcmp(strrep('aaa', 'a', 'bb'), 'bbbbbb'))
        assert(strcmp(['ab' 'cd'], 'abcd') && strcmp(strcat('ab ', 'cd'), 'abcd'))
        assert(strcmp(regexprep('2026-01-31', '(\d+)-(\d+)-(\d+)', '$3/$2/$1'), '31/01/2026'))
        t = regexp('id=42; id=7', 'id=(\d+)', 'tokens');
        assert(strcmp(t{2}{1}, '7'))
        n = regexp('key: value', '(?<k>\w+): (?<v>\w+)', 'names');
        assert(strcmp(n.k, 'key') && strcmp(n.v, 'value'))
        assert(contains('hello', 'ell') && startsWith('hello', 'he') && endsWith('hello', 'lo'))
        assert(strcmp(mat2str([1 2; 3 4]), '[1 2;3 4]'))
        assert(strcmp(['총 ' num2str(3) '개'], '총 3개'))
    "#);
}

#[test]
fn limits_stop_runaway_scripts() {
    assert!(err("while true, end").contains("stopped"));
    assert!(err("a = f(1);\nfunction y = f(x)\n y = f(x);\nend").contains("too deeply"));
    assert!(err("x = zeros(1e5, 1e5);").contains("too large"));
    assert!(err("try, while true, end, catch, end").contains("stopped"), "limits cannot be caught");
    assert!(err("readmatrix('data.csv')").contains("not allowed"));
    assert!(err("x = 1; save out.mat x").contains("not allowed"));
}

#[test]
fn sheets_charts_and_session() {
    let mut wb = Workbook::new();
    let sheet = wb.sheets()[0].name.clone();
    for (a1, v) in [("A1", "x"), ("B1", "y"), ("A2", "1"), ("B2", "2"), ("A3", "2"), ("B3", "4"), ("A4", "3"), ("B4", "6")] {
        wb.set(&sheet, CellCoord::from_a1(a1).unwrap(), v).unwrap();
    }
    wb.recalc();
    let mut session = Session::new();
    let r = session.run(
        &format!("M = readmatrix('{sheet}'); T = readtable('A1:B4'); s = sum(T.y); writematrix(M * 10, 'Out!A1');"),
        Some(&wb),
        &sheet,
        FileAccess::None,
    );
    assert_eq!(r.error, None);
    r.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.value_a1("Out", "B3").display(), "60");
    // variables stay for the next run
    let r = session.run("disp(s); plot(M(:,1), M(:,2)); title('line'); hold on; scatter(M(:,1), M(:,2) + 1); bar(M(:,2))", Some(&wb), &sheet, FileAccess::None);
    assert_eq!(r.error, None);
    assert_eq!(r.output.trim(), "12");
    assert_eq!(r.changes.charts.len(), 1, "hold on keeps one figure");
    assert!(session.variables().iter().any(|v| v.0 == "M" && v.1 == "[3x2 double]"));
    r.changes.apply(&mut wb).unwrap();
    assert_eq!(wb.sheet("Figure1").unwrap().look.charts.len(), 1);

    wb.sheet_mut(&sheet).unwrap().column_mut(1).encrypted = true;
    let r = session.run("M2 = readmatrix(); c = readcell('B2'); disp(c)", Some(&wb), &sheet, FileAccess::None);
    assert_eq!(r.error, None);
    assert!(r.output.contains("encrypted") && r.output.contains("****"), "{}", r.output);
    wb.set_a1(&sheet, "H1", "=B2").unwrap();
    wb.recalc();
    let r = session.run("c = readcell('H1'); disp(c)", Some(&wb), &sheet, FileAccess::None);
    assert!(r.output.contains("encrypted") && r.output.contains("****"), "{}", r.output);
    let r = session.run(&format!("writematrix(1, '{sheet}!B2')"), Some(&wb), &sheet, FileAccess::None);
    assert!(r.error.is_none());
    assert!(r.changes.apply(&mut wb).unwrap_err().contains("encrypted"));
}

#[test]
fn files_inside_the_script_folder() {
    let dir = std::env::temp_dir().join(format!("aegis-matlab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let files = FileAccess::Within(dir.clone());
    let r = run(
        "A = magic3(); writematrix(A, 'a.csv'); B = readmatrix('a.csv'); assert(isequal(A, B)); save vars.mat A; clear; load vars.mat; assert(A(1) == 8)\nfunction M = magic3()\n M = [8 1 6; 3 5 7; 4 9 2];\nend",
        None,
        "",
        files.clone(),
    );
    assert_eq!(r.error, None, "{}", r.output);
    let r = run("readmatrix('../secret.csv')", None, "", files);
    assert!(r.error.unwrap().contains("relative paths"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn formula_function() {
    let mut wb = Workbook::with_registry(aegis_matlab::registry());
    let sheet = wb.sheets()[0].name.clone();
    for (a1, v) in [("A1", "1"), ("A2", "2"), ("A3", "3")] {
        wb.set(&sheet, CellCoord::from_a1(a1).unwrap(), v).unwrap();
    }
    for (a1, f) in [
        ("C1", "=MATLAB.EVAL(\"sum(x.^2)\", A1:A3)"),
        ("C2", "=MATLAB.EVAL(\"@(a,b) a'*b\", A1:A3, A1:A3)"),
        ("C3", "=MATLAB.EVAL(\"sum((1:x).^2)\", 10)"),
        ("E1", "=MATLAB.EVAL(\"[x1 x1*2]\", A1:A3)"),
        ("H1", "=MATLAB.EVAL(\"plot(x)\", A1:A3)"),
        ("H2", "=MATLAB.EVAL(\"readmatrix('A1')\")"),
    ] {
        wb.set(&sheet, CellCoord::from_a1(a1).unwrap(), f).unwrap();
    }
    wb.recalc();
    assert_eq!(wb.value_a1(&sheet, "C1").display(), "14");
    assert_eq!(wb.value_a1(&sheet, "C2").display(), "14");
    assert_eq!(wb.value_a1(&sheet, "C3").display(), "385");
    assert_eq!(wb.value_a1(&sheet, "F3").display(), "6");
    assert!(wb.value_a1(&sheet, "H1").display().starts_with('#'));
    assert!(wb.value_a1(&sheet, "H2").display().starts_with('#'));
    // the formula follows its inputs
    wb.set(&sheet, CellCoord::from_a1("A1").unwrap(), "10").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1(&sheet, "C1").display(), "113");
}

#[test]
fn odd_input_never_panics() {
    let snippets = [
        "[",
        "]",
        "(",
        "x = ",
        "for",
        "if 1",
        "end",
        "'",
        "a(1,2,3) = 1",
        "zeros(-1)",
        "ones(2)(3,3)",
        "x = []; x(0)",
        "reshape(1:4, 3, [])",
        "inv([])",
        "det([1 2])",
        "eig([])",
        "mean()",
        "sum('a')",
        "cell2mat({})",
        "strsplit(1)",
        "@",
        "a.b.c = 1; a.b(2)",
        "fzero(1, 2)",
        "ode45(@(t,y) [1;2], [0 1], 1)",
        "linspace(0,1,0)",
        "polyfit([], [], 1)",
        "roots([])",
        "fft([])",
        "diff([])",
        "max([])",
        "x = 1:3; x{2}",
        "c = {}; c{3}.a = 2",
        "struct('a')",
        "num2str({1})",
        "sprintf()",
        "error()",
        "repmat([1], -1, 2)",
        "interp1([1],[1],2)",
        "unique({1 2})",
        "norm([1 2;3 4], 3)",
        "kron(ones(3000), ones(3000))",
        "[1:3]'*[1:3] \\ 1",
        "[V,D]=eig([1 1;0 1])",
        "a = 1; a(2,2,2) = 1",
        "histogram([])",
        "pie([])",
        "bar([])",
        "plot()",
        "trapz([])",
        "median([])",
        "mode([])",
        "std([])",
        "chol([1 2;3 -4])",
    ];
    for s in snippets {
        let _ = run(s, Some(&Workbook::new()), "Sheet1", FileAccess::None);
        let _ = run(s, None, "", FileAccess::None);
    }
}

#[test]
fn readtable_uses_names_from_the_column_settings() {
    let mut wb = aegis_core::workbook::Workbook::new();
    let sheet = wb.sheets()[0].name.clone();
    for (a1, v) in [("A1", "1"), ("A2", "2"), ("B1", "10"), ("B2", "20")] {
        wb.set_a1(&sheet, a1, v).unwrap();
    }
    for (c, name) in ["x", "y"].iter().enumerate() {
        wb.sheet_mut(&sheet).unwrap().column_mut(c as u32).name = name.to_string();
    }
    let code = format!("t = readtable('{sheet}'); disp(sum(t.y) + numel(t.x))");
    let out = aegis_matlab::run(&code, Some(&wb), &sheet, aegis_core::changes::FileAccess::None);
    assert_eq!(out.error, None);
    assert_eq!(out.output.trim(), "32");
    // a block of the sheet has them too
    let code = format!("t = readtable('{sheet}!A1:B2'); u = readtable('{sheet}', 'Range', 'B1:B2'); disp(sum(t.y) + numel(u.y))");
    let out = aegis_matlab::run(&code, Some(&wb), &sheet, aegis_core::changes::FileAccess::None);
    assert_eq!(out.error, None);
    assert_eq!(out.output.trim(), "32");
}

#[test]
fn end_works_inside_brackets_of_an_index() {
    ok(r#"
        A = [10 20 30 40; 50 60 70 80];
        assert(isequal(A(1, [1 end]), [10 40]))
        assert(isequal(A([1 end], end), [40; 80]))
        A(:, [2 end]) = [];
        assert(isequal(A, [10 30; 50 70]))
        c = {1, 'two', 3};
        assert(isequal(c{end}, 3))
    "#);
    err("x = [1 end]");
}

#[test]
fn magic_bits_and_histc() {
    ok(r#"
        assert(isequal(magic(3), [8 1 6; 3 5 7; 4 9 2]))
        assert(isequal(magic(4), [16 2 3 13; 5 11 10 8; 9 7 6 12; 4 14 15 1]))
        assert(isequal(magic(6), [35 1 6 26 19 24; 3 32 7 21 23 25; 31 9 2 22 27 20; 8 28 33 17 10 15; 30 5 34 12 14 16; 4 36 29 13 18 11]))
        for n = [5 8 10 12]
            M = magic(n); s = n * (n^2 + 1) / 2;
            assert(all(sum(M) == s) && all(sum(M, 2) == s) && trace(M) == s && isequal(sort(M(:))', 1:n^2))
        end
        assert(bitand(12, 10) == 8 && bitor(12, 10) == 14 && bitxor(12, 10) == 6)
        assert(bitshift(1, 4) == 16 && bitshift(20, -2) == 5)
        assert(isequal(histc([1 2 2 3 5], 1:5), [1 2 1 0 1]))
        N = null([1 1; 1 1]);
        assert(numel(N) == 2 && norm([1 1; 1 1] * N) < 1e-12)
        assert(isequal(size(null([1 2 3])), [3 2]) && isempty(null(eye(2))))
        assert(str2num('3+4') == 7 && isequal(str2num('1:3'), 1:3) && isempty(str2num('abc')))
        for k = 1:0, end
        assert(isempty(k))
    "#);
    err("bitand(-1, 2)");
}

#[test]
fn distribution_functions() {
    // reference values: SciPy
    ok(r#"
        near = @(a, b) abs(a - b) < 1e-9 * max(1, abs(b));
        assert(near(tcdf(2.1, 7), 0.9630644018935387) && near(tinv(0.975, 10), 2.2281388519862744))
        assert(near(chi2cdf(5, 3), 0.8282028557032668) && near(chi2inv(0.95, 3), 7.814727903251179))
        assert(near(fcdf(3, 2, 10), 0.904632568359375) && near(finv(0.95, 2, 10), 4.1028210151304))
        assert(near(binopdf(3, 10, 0.4), 0.21499084800000001) && near(binocdf(3, 10, 0.4), 0.3822806016))
        assert(near(poisspdf(2, 3), 0.22404180765538775) && near(poisscdf(2, 3), 0.42319008112684364))
        assert(near(expcdf(2, 4), 1 - exp(-0.5)) && near(unifcdf(3, 2, 6), 0.25))
        assert(isequal(binocdf([-1 10], 10, 0.4), [0 1]))
    "#);
    err("tcdf(1)");
}

#[test]
fn string_arrays() {
    ok(r#"
        assert("a" + "b" == "ab" && string(12) + "원" == "12원")
        z = ["a" "b"; "c" "dd"];
        assert(isequal(size(z), [2 2]) && z(2,2) == "dd" && isstring(z))
        z(3,1) = "new"; assert(isequal(size(z), [3 2]))
        assert(isequal("x" + (1:3), ["x1" "x2" "x3"]))
        assert(isequal("a" == ["a" "b"], [true false]))
        assert(isequal(split("a,b,c", ","), ["a"; "b"; "c"]) && strjoin(["a" "b"], "-") == "a-b")
        assert(isequal(sort(["b" "a" "c"], 'descend'), ["c" "b" "a"]))
        [u, i, j] = unique(["b" "a" "b"]); assert(isequal(u, ["a" "b"]) && isequal(j(:)', [2 1 2]))
        assert(length("hello") == 1 && strlength("hello") == 5 && numel('hello') == 5)
        assert(double("3.5") == 3.5 && isnan(str2double("x")))
        assert(strcmp(sprintf("%s-%d", "ab", 3), 'ab-3') && upper("abc") == "ABC")
        assert(regexp("INV-2026-001", "\d+", "match") == ["2026" "001"])
        assert(replace("a-b", "-", "+") == "a+b" && extractBefore("abc-def", "-") == "abc" && extractAfter("abc-def", "-") == "def")
        k = 0; switch "b", case {"a","b"}, k = 1; end, assert(k == 1)
        assert(ischar(char("abc")) && ~ischar("a") && isequal("a", 'a'))
    "#);
}

#[test]
fn dates_and_durations() {
    ok(r#"
        d = datetime(2026,12,24);
        assert(d.Year == 2026 && month(d) == 12 && weekday(d) == 5)
        assert(strcmp(char(d + calmonths(2)), '2027-02-24'))
        assert(datetime(2026,1,31) + calmonths(1) == datetime(2026,2,28))
        assert(hours(datetime(2026,12,24,9,30,0) - d) == 9.5)
        assert(days(datetime('2026-03-05') - datetime('2026-02-28')) == 5)
        r = datetime(2026,1,1):calmonths(1):datetime(2026,4,1);
        assert(numel(r) == 4 && isequal(month(r), 1:4) && all(diff(r) > days(27)))
        assert(datetime('31/12/2026', 'InputFormat', 'dd/MM/yyyy') == datetime(2026,12,31))
        assert(datenum(2026,12,31) == 740347 && strcmp(datestr(740347, 'yyyy-mm-dd'), '2026-12-31'))
        assert(dateshift(d, 'end', 'month') == datetime(2026,12,31))
        assert(string(d, 'yyyy-MM') == "2026-12" && minutes(90) + hours(1) == minutes(150))
        assert(isequal(hours(0.1) + hours(0.2), hours(0.3)) && hours(minutes(20) * 3) == 1)
        t = datetime(2026,12,24,9,0,0):minutes(10):datetime(2026,12,24,10,0,0);
        assert(numel(t) == 7 && t(4) == datetime(2026,12,24,9,30,0) && isequal(minutes(diff(t)), 10*ones(1,6)))
        assert(datetime('2026-12-24 09:30:00') == datetime(2026,12,24) + hours(9.5))
        assert(seconds(milliseconds(0.25)) == 0.00025)
        assert(datetime(46380, 'ConvertFrom', 'excel') == datetime(2026,12,24) && isnat(NaT))
    "#);
}

/// Reference values from numpy and scipy.
#[test]
fn regression_and_programming() {
    ok(r#"
        near = @(a, b) all(abs(a(:) - b(:)) <= 1e-7 * max(1, abs(b(:))));
        X = [1 1;1 2;1 3;1 4;1 5]; y = [1;2;4;5;7.5];
        [b, bint, r, rint, stats] = regress(y, X);
        assert(near(b, [-0.9; 1.6]) && near(stats(1), 1 - sum(r.^2)/sum((y-mean(y)).^2)) && all(bint(:,1) < b & b < bint(:,2)))
        m = fitlm([1;2;3;4],[2;4;5;8]);
        assert(near(m.Coefficients.Estimate, [0; 1.9]) && m.Rsquared.Ordinary > 0.9)
        [x, f, e] = linprog([-1;-1],[1 2;3 1],[4;6],[],[],[0;0],[]);
        assert(near(x, [1.6; 1.2]) && near(f, -2.8) && e == 1)
        [x, f] = quadprog([2 0;0 2],[-2;-5],[1 2],[3]);
        assert(near(x, [0.4; 1.3]))
        x = quadprog([2 0;0 2],[-2;-5],[1 2;-1 2;-1 -2;1 0;0 1],[6;2;2;4;3],[1 1],[3],[0;0]);
        assert(near(x, [4/3; 5/3]))
        assert(near(irr([-100 60 60]), 0.130662386) && near(pvvar([-100 60 60], 0.1), 60/1.1 + 60/1.21 - 100))
        T = table([1;2;1],{'a';'b';'c'},[3;4;5],'VariableNames',{'g','n','v'});
        G = groupsummary(T, 'g', 'sum');
        assert(height(T) == 3 && isequal(G.sum_v, [8; 4]) && strcmp(T.n{2}, 'b'))
        assert(isequal(accumarray([1;2;1],[10;20;30],[],@max), [30;20]))
        [Q, R] = qr([1 2;3 4;5 6], 0);
        assert(norm(Q*R - [1 2;3 4;5 6]) < 1e-12 && isequal(size(Q), [3 2]))
        assert(isequal(fillmissing([1 NaN 3],'linear'), [1 2 3]))
    "#);
}

/// Inputs that used to stop the program or never came back.
#[test]
fn odd_inputs_are_answered() {
    ok(r#"
        assert(isnan(prctile(3, NaN)))
        assert(isequal(datestr(Inf), 'Inf'))
        assert(isequal(datestr(NaN), 'NaT'))
    "#);
    err("scatter(\"x\", 1, 0)");
    err("datestr(1e300)");
}

/// Values from MATLAB's documentation, scipy and numpy.
#[test]
fn options_do_what_they_say() {
    ok(r#"
        near = @(a, b) isequal(size(a), size(b)) && all(abs(a(:) - b(:)) < 1e-9);
        assert(isequal(round([1234.5678 0.00123456], 3, 'significant'), [1230 0.00123]))
        assert(isequal(round(1250, -2), 1300) && isequal(round(2.675, 2), 2.68))
        assert(isequal(cumsum([1 2 3], 'reverse'), [6 5 3]) && isequal(cumsum([1 NaN 2], 'omitnan'), [1 1 3]))
        assert(isequal(cumprod([NaN 2 3], 'omitnan'), [1 2 6]))
        assert(isnan(max([1 NaN 3], [], 'includenan')) && max([1 NaN 3]) == 3)
        [m, i] = max([1 9; 7 2], [], 'all'); assert(m == 9 && i == 3)
        assert(near(var([1 2 3], [.2 .3 .5]), 0.61))
        assert(isequal(normalize([1 2 3], 'range'), [0 .5 1]) && isequal(normalize([2 4], 'range', [-1 1]), [-1 1]))
        assert(near(normalize([1 2 3], 'center', 'mean'), [-1 0 1]))
        assert(isequal(find([0 1 0 1], 1, 'last'), 4))
        assert(isequal(unique([1 2; 1 2; 3 4], 'rows'), [1 2; 3 4]))
        assert(isequal(size(unique([NaN NaN 1])), [1 3]))
        [c, ia, ib] = intersect([5 1 3 3], [3 5]); assert(isequal(c, [3 5]) && isequal(ia, [3; 1]) && isequal(ib, [1; 2]))
        assert(isequal(setdiff([5 1 3 1], 3, 'stable'), [5 1]))
        assert(isequal(ismember([1 2; 3 4], [3 4; 5 6], 'rows'), [false; true]))
        assert(isequal(accumarray([1 1; 2 2; 1 1], [1; 2; 3]), [4 0; 0 2]))
        assert(isequal(histcounts([1 2 2 3], [0 2 4], 'Normalization', 'probability'), [.25 .75]))
        assert(near(corr([1; 2; 3; 4], [2; 4; 5; 9]), 0.964763821237732))
        assert(near(corr([1; 2; 3; 4], [2; 9; 5; 6], 'Type', 'Spearman'), 0.4))
        assert(near(cov([1 2 3], 1), 2/3))
        assert(near(normcdf(1.96, 'upper'), 0.0249978951482204))
        assert(near(tcdf(2, 5, 'upper'), 0.0509697394149292))
        assert(isequal(nchoosek([1 2 3], 2), [1 2; 1 3; 2 3]) && nchoosek(5, 2) == 10)
        assert(near(interp1([1 2 3 4], [1 4 9 16], 2.5, 'pchip'), 6.239583333333333))
        assert(near(2^[1 2; 3 4], [10.4827 14.1519; 21.2278 31.7106]) || max(max(abs(2^[1 2; 3 4] - [10.4827 14.1519; 21.2278 31.7106]))) < 1e-3)
        assert(isequal(contains({'abc', 'x'}, 'B', 'IgnoreCase', true), [true false]))
        assert(strcmp(sprintf('%s', 65), 'A') && strcmp(sprintf('%d', 'ab'), '9798'))
        assert(isequal(strsplit('a,,b', ','), {'a', 'b'}))
        assert(isequal(strsplit('a,,b', ',', 'CollapseDelimiters', false), {'a', '', 'b'}))
        assert(strcmp(regexprep('aXbx', 'x', '-', 'once', 'ignorecase'), 'a-bx'))
        assert(strcmp(func2str(@(x) x + 1), '@(x)x+1'))
        assert(intmin('int8') == -128 && intmax == 2147483647)
        assert(exist('sin') == 5 && exist('mean') == 2 && exist('nothing_here') == 0)
        assert(isequal(dot([1 2; 3 4], [1 2; 3 4]), [10 20]))
        assert(isequal(rmmissing([1 NaN; 2 3], 2), [1; 2]))
        d = datetime(2026, 3, 1);
        assert(day(d, 'dayofyear') == 60 && day(d, 'dayofweek') == 1 && week(datetime(2026, 1, 31)) == 5)
        assert(isequal(month(d, 'shortname'), {'Mar'}))
    "#);
}

/// An option nobody knows is an error: the answer would be another one than MATLAB's.
#[test]
fn unknown_options_are_refused() {
    for call in [
        "sum([1 2 3], 'zzz')",
        "std([1 2 3], 0, 'zzz')",
        "cumsum([1 2], 'zzz')",
        "sort([3 1], 'zzz')",
        "unique([3 1], 'zzz')",
        "round(2.5, 0, 'zzz')",
        "mod(5, 3, 1)",
        "sqrt(4, 2)",
        "eig([2 1; 1 2], 'zzz')",
        "normcdf(1, 0, 1, 'zzz')",
        "strrep('abc', 'b', 'c', 'd')",
        "contains('abc', 'b', 'zzz')",
        "upper('a', 'b')",
        "year(datetime(2026, 1, 1), 'zzz')",
        "datetime(2026, 1, 1, 0, 0, 0, 'zzz')",
        "zeros(1, 2, 'zzz')",
        "repmat(1, 2, 2, 'zzz')",
        "histcounts([1 2], [0 1 2], 'zzz')",
        "fillmissing([1 NaN], 'linear', 'zzz')",
        "irr([-1 2], 0, 'zzz')",
        "integral(@(x) x, 0, 1, 'zzz')",
    ] {
        err(call);
    }
}

#[test]
fn functions_added_later() {
    ok(r#"
        near = @(a, b) isequal(size(a), size(b)) && all(abs(a(:) - b(:)) < 1e-9);
        assert(near(iqr([1 2 3 4]), 2) && near(geomean([1 4]), 2) && near(harmmean([1 3]), 1.5))
        assert(near(mad([1 2 6]), 2) && mad([1 2 6], 1) == 1 && trimmean([1 2 3 4 100], 40) == 3)
        assert(isequal(movsum(1:5, 3), [3 6 9 12 9]) && isequal(movmean(1:5, [2 0]), [1 1.5 2 3 4]))
        assert(isequal(movmax([1 5 2 4], 2), [1 5 5 4]) && isequal(movsum(1:5, 3, 'Endpoints', 'discard'), [6 9 12]))
        [v, i] = maxk([3 1 2], 2); assert(isequal(v, [3 2]) && isequal(i, [1 3]) && isequal(mink([3 1 2], 2), [1 2]))
        [lo, hi] = bounds([3 1 2]); assert(lo == 1 && hi == 3)
        assert(isequal(topkrows([3 1; 1 9; 3 2], 2), [3 2; 3 1]))
        assert(isequal(discretize([1 5 9 12], [0 4 8 12]), [1 2 3 3]) && isnan(discretize(13, [0 4])))
        assert(isequal(rescale([1 2 3]), [0 .5 1]) && isequal(vecnorm([3 0; 4 5]), [5 5]))
        assert(isequal(isoutlier([1 1 1 1 50]), logical([0 0 0 0 1])))
        assert(isequaln(standardizeMissing([1 -99], -99), [1 NaN]))
        assert(near(beta(2, 3), 1/12) && near(gammainc(1, 2), 0.264241117657115) && near(betainc(.5, 2, 3), 0.6875))
        assert(isequal(factor(12), [2 2 3]) && isequal(nonzeros([1 0 2]), [1; 2]))
        assert(near(integral2(@(x, y) x .* y, 0, 1, 0, 1), .25) && near(integral2(@(x, y) x, 0, 1, 0, @(x) x), 1/3))
        assert(isequal(toeplitz([1 2 3]), [1 2 3; 2 1 2; 3 2 1]) && isequal(hankel([1 2]), [1 2; 2 0]))
        assert(isequal(vander([1 2 3]), [1 1 1; 4 2 1; 9 3 1]) && isequal(blkdiag(1, [2 3]), [1 0 0; 0 2 3]))
        assert(near(hilb(2), [1 .5; .5 1/3]) && near(invhilb(2), [4 -6; -6 12]) && isequal(compan([1 2 3]), [-2 -3; 1 0]))
        assert(issorted([1 2 3]) && ~issorted([1 3 2]) && issymmetric([1 2; 2 1]))
        [t, r] = strtok('  ab cd'); assert(strcmp(t, 'ab') && strcmp(r, ' cd'))
        assert(strcmp(strjust('a  ', 'right'), '  a') && strcmp(dec2base(10, 3), '101') && base2dec('101', 3) == 10)
        assert(strcmp(validatestring('app', {'apple', 'banana'}), 'apple'))
        assert(hours(duration(1, 30, 0)) == 1.5)
        assert(near(yearfrac(datetime(2001, 3, 14), datetime(2001, 9, 14)), 184/365))
        assert(near(yearfrac(datetime(2026, 1, 1), datetime(2026, 7, 1), 1), 0.5))
        assert(isbetween(datetime(2026, 1, 5), datetime(2026, 1, 1), datetime(2026, 1, 31)))
    "#);
}
