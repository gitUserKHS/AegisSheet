//! Maps, struct arrays, tables and arrays with more than two dimensions.

use aegis_core::changes::FileAccess;
use aegis_core::workbook::Workbook;
use aegis_matlab::{eval_formula, run, Session};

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
fn maps() {
    ok(r#"
        m = containers.Map();
        assert(m.Count == 0 && isempty(m) && strcmp(m.KeyType, 'char') && strcmp(m.ValueType, 'any'))
        m('kim') = 3; m('lee') = [1 2 3]; m("choi") = 'x';
        assert(m.Count == 3 && length(m) == 3 && numel(m) == 3 && m.length() == 3)
        assert(isequal(keys(m), {'choi', 'kim', 'lee'}) && isequal(m.keys(), m.keys))
        assert(isKey(m, 'kim') && ~m.isKey('park') && isequal(isKey(m, {'kim', 'park'; 'lee', 1}), [true false; true false]))
        assert(isequal(values(m, {'lee', 'kim'}), {[1 2 3], 3}))
        x = m('lee'); assert(x(2) == 2)
        % a map is a handle: a copy is the same map, also inside a function
        n = m; n('new') = 1; assert(isKey(m, 'new'))
        add(m, 'more'); assert(m('more') == 7)
        remove(m, 'new'); m.remove({'more', 'choi'}); assert(m.Count == 2)
        k = containers.Map({'a', 'b'}, [10 20]);
        assert(k('b') == 20 && strcmp(k.ValueType, 'double') && isequal(k.values, {10, 20}))
        d = containers.Map('KeyType', 'double', 'ValueType', 'any');
        d(3) = 'three'; d(-1) = 'minus'; d(3) = 'drei';
        assert(isequal(d.keys, {-1, 3}) && strcmp(d(3), 'drei'))
        one = containers.Map('only', [4 5]); assert(isequal(one('only'), [4 5]))
        both = [k; containers.Map({'b', 'c'}, [0 30])];
        assert(isequal(both.keys, {'a', 'b', 'c'}) && both('b') == 0 && k('b') == 20)
        total = 0; for key = keys(k), total = total + k(key{1}); end
        assert(total == 30)
        s.map = containers.Map(); s.map('q') = struct('n', 1); assert(s.map('q').n == 1)
        f = @(name) k(name); assert(f('a') == 10 && isequal(cellfun(f, {'b', 'a'}), [20 10]))
        assert(isa(m, 'containers.Map') && isobject(m) && strcmp(class(m), 'containers.Map'))
        assert(isequal(k, containers.Map({'b', 'a'}, [20 10])) && ~isequal(k, both))
        function add(m, key), m(key) = 7; end
    "#);
    assert!(err("m = containers.Map(); m('no')").contains("'no' is not in the map"));
    assert!(err("m = containers.Map(); m(1) = 2").contains("texts"));
    assert!(err("m = containers.Map('KeyType','double','ValueType','double'); m('a') = 2").contains("numbers"));
    assert!(err("m = containers.Map({'a','b'}, [1 2 3])").contains("2 keys and 3 values"));
    assert!(err("m = containers.Map(); m.Size").contains("no property"));
    assert_eq!(ok("m = containers.Map('a', 1)"), "m =\n  Map with properties:\n        Count: 1\n      KeyType: char\n    ValueType: any\n");
}

#[test]
fn a_map_keeps_its_pairs_between_runs() {
    let mut s = Session::new();
    assert_eq!(s.run("m = containers.Map(); m('a') = 1;", None, "", FileAccess::None).error, None);
    assert_eq!(s.run("m('b') = 2; disp(m.Count)", None, "", FileAccess::None).output, "2\n");
    assert_eq!(s.variables(), [("m".to_string(), "[containers.Map with 2 keys]".to_string())]);
}

#[test]
fn struct_arrays() {
    ok(r#"
        s(2).a = 5; s(1).a = 'x'; s(3).b = [1 2];
        assert(isequal(size(s), [1 3]) && isstruct(s) && isempty(s(2).b) && isequal(fieldnames(s), {'a'; 'b'}))
        t = struct('name', {'Kim', 'Lee', 'Park'}, 'age', {30, 41, 25}, 'team', 'red');
        assert(isequal([t.age], [30 41 25]) && isequal({t.name}, {'Kim', 'Lee', 'Park'}) && strcmp(t(3).team, 'red'))
        [~, i] = sort([t.age]); t = t(i); assert(isequal({t.name}, {'Park', 'Kim', 'Lee'}))
        t(end+1) = struct('age', 50, 'team', 'blue', 'name', 'Choi'); assert(numel(t) == 4 && t(end).age == 50)
        t(2) = []; assert(isequal([t.age], [25 41 50]))
        assert(numel(t([t.age] > 30)) == 2)
        t(1).age = t(1).age + 1; t(2).name(1) = 'R'; assert(t(1).age == 26 && strcmp(t(2).name, 'Ree'))
        [t.age] = deal(0); assert(isequal([t.age], [0 0 0]))
        v = {7, 8, 9}; [t.age] = v{:}; [t(1:2).team] = deal('a', 'b'); assert(isequal([t.age], 7:9) && strcmp(t(2).team, 'b'))
        assert(isequal(arrayfun(@(p) p.age * 2, t), [14 16 18]))
        n = 0; for p = t, n = n + p.age; end, assert(n == 24)
        t = rmfield(t, {'team', 'name'}); assert(isequal(fieldnames(t), {'age'}) && isequal(size(t'), [3 1]))
        q.items(3).qty = 4; q.items(2).tags{2} = 'z'; q.items(3).qty(2) = 5;
        assert(numel(q.items) == 3 && isequal(q.items(3).qty, [4 5]) && strcmp(q.items(2).tags{2}, 'z') && isempty(q.items(1).qty))
        u = [struct('a', 1), struct('a', 2)]; u = [u; struct('a', {3, 4})]; assert(isequal(size(u), [2 2]) && u(2, 1).a == 3)
        assert(isequal(u, reshape(struct('a', {1, 3, 2, 4}), 2, 2)) && isequal([u(:, 2).a], [2 4]))
        e = struct('a', {}); assert(isempty(e) && isequal(size(e), [0 0]) && isfield(e, 'a')); e(1).a = 2; assert(e.a == 2)
        g = struct('list', {{1, 2}}); assert(isequal(size(g), [1 1]) && isequal(g.list, {1, 2}))
        c = struct2cell(struct('a', 1, 'b', 'x')); assert(isequal(c, {1; 'x'}))
        w = cell2struct({1 2 3; 'x' 'y' 'z'}, {'n'; 't'}, 1); assert(isequal(size(w), [3 1]) && strcmp(w(2).t, 'y'))
        r = repmat(struct('k', 0), 1, 3); r(2).k = 1; assert(isequal([r.k], [0 1 0]))
        names = regexp('a=1;b=2', '(?<k>\w)=(?<v>\d)', 'names'); assert(strcmp(names(2).k, 'b') && strcmp(names(1).v, '1'))
        w = arrayfun(@(k) struct('k', k), [1 2; 3 4]); assert(isequal(size(w), [2 2]) && w(2, 1).k == 3)
        x.list = 1:4; x.list(2) = []; assert(isequal(x.list, [1 3 4]))
    "#);
    assert!(err("s = struct('a', {1,2}); s.a = 3").contains("deal"));
    assert!(err("s = struct('a', {1,2}); x = s.a").contains("[s.name]"));
    assert!(err("s = struct('a', {1,2}); s(3) = struct('b', 1)").contains("different fields"));
    assert!(err("s = struct('a', {1,2}, 'b', {1,2,3})").contains("differ in size"));
    assert_eq!(ok("s = struct('a', {1,2})"), "s =\n  1x2 struct array with fields:\n    a\n");
}

#[test]
fn a_cell_in_a_cell_stays_one_element() {
    ok(r#"
        c = {1, {2, 3}}; assert(numel(c) == 2 && isequal(c{2}, {2, 3}) && c{2}{1} == 2)
        d = {c, 'x'}; assert(numel(d) == 2 && iscell(d{1}))
        e = {c{:}, 4}; assert(numel(e) == 3 && isequal([c, {5}], {1, {2, 3}, 5}))
        [f{1:3}] = deal('x'); assert(isequal(f, {'x', 'x', 'x'}))
    "#);
    // nor may it take the program down
    assert!(err("c = {}; for i = 1:100000, c = {c}; end").contains("deep"));
    assert!(err("s = struct(); for i = 1:100000, s.a = s; end").contains("deep"));
    ok("m = containers.Map(); m('me') = m; n = containers.Map(); n('me') = n; isequal(m, n); m");
    ok("m = containers.Map(); top = m; for i = 1:30000, n = containers.Map(); m('x') = n; m = n; end; clear");
}

#[test]
fn more_than_two_dimensions() {
    ok(r#"
        A = zeros(2, 3, 2); A(:, :, 1) = [1 2 3; 4 5 6]; A(:, :, 2) = [7 8 9; 10 11 12];
        assert(isequal(size(A), [2 3 2]) && ndims(A) == 3 && numel(A) == 12 && length(A) == 3 && size(A, 3) == 2)
        assert(A(2, 3, 2) == 12 && A(end) == 12 && isequal(A(:, :, end), [7 8 9; 10 11 12]) && isequal(A(:, 2, 1), [2; 5]))
        assert(isequal(size(sum(A)), [1 3 2]) && isequal(sum(A, 3), [8 10 12; 14 16 18]) && sum(A(:)) == 78 && sum(A, 'all') == 78)
        assert(isequal(sum(A, [1 2]), reshape([21 57], 1, 1, 2)) && sum([1 2; 3 4], [1 2]) == 10)
        assert(isequal(max(A, [], 3), A(:, :, 2)) && isequal(mean(A, 3), [4 5 6; 7 8 9]))
        [m, i] = max(A, [], 3); assert(isequal(i, 2 * ones(2, 3)))
        assert(isequal(squeeze(A(1, 2, :)), [2; 8]) && isequal(size(permute(A, [3 1 2])), [2 2 3]))
        assert(isequal(ipermute(permute(A, [2 3 1]), [2 3 1]), A))
        B = 2 * A + 1; assert(B(2, 3, 2) == 25 && isequal(size(A > 5), [2 3 2]) && isequal(A(A > 10)', [11 12]))
        C = cat(3, [1 2; 3 4], [5 6; 7 8]); C(:, :, 3) = eye(2); assert(isequal(size(C), [2 2 3]))
        C(:, :, 1) = []; assert(isequal(C(:, :, 1), [5 6; 7 8])); C(:, :, 1) = []; assert(isequal(size(C), [2 2]))
        [r, c] = size(A); assert(r == 2 && c == 6); [r, c, p, q] = size(A); assert(isequal([r c p q], [2 3 2 1]))
        assert(isequal(size(reshape(1:24, 2, 3, [])), [2 3 4]) && isequal(size(zeros(size(A))), size(A)) && isequal(size(rand(2, 2, 1)), [2 2]))
        assert(isequal(size(repmat([1 2], 2, 1, 3)), [2 2 3]) && isequal(size(cell(1, 2, 2)), [1 2 2]))
        [X, Y, Z] = meshgrid(1:2, 1:3, 1:4); assert(isequal(size(X), [3 2 4]) && X(1, 2, 1) == 2 && Y(3, 1, 1) == 3 && Z(1, 1, 4) == 4)
        [r, c, p] = ind2sub([2 3 4], 24); assert(isequal([r c p], [2 3 4]) && sub2ind([2 3 4], 2, 3, 4) == 24)
        assert(isequal(pagemtimes(C, C), C * C) && isequal(sqrt(A .^ 2), A) && all(A(:) > 0) && isequal(-(-A), A))
        D = []; D(:, :, 2) = [1 2; 3 4]; assert(isequal(D(:, :, 1), zeros(2)) && D(2, 1, 2) == 3)
        s = arrayfun(@(x) x * 2, A); assert(isequal(s, 2 * A))
        k = {}; k{2, 1, 2} = 'q'; assert(isequal(size(k), [2 1 2]) && strcmp(k{2, 1, 2}, 'q') && isempty(k{1}))
        n = 0; for i = 1:size(A, 3), n = n + sum(sum(A(:, :, i))); end, assert(n == 78)
        if A, n = 1; end, assert(n == 1)
        f.data = zeros(2, 2, 2); f.data(1, 2, 2) = 5; assert(f.data(1, 2, 2) == 5 && sum(f.data(:)) == 5)
    "#);
    assert!(err("A = zeros(2,3,2); A(1,1,3)").contains("out of bounds"));
    assert!(err("A = zeros(2,3,2); A * A").contains("pagemtimes"));
    assert!(err("A = zeros(2,3,2); A'").contains("permute"));
    assert!(err("A = zeros(2,3,2); inv(A)").contains("two dimensions"));
    assert!(err("A = zeros(2,3,2); A + zeros(2,2,2)").contains("2x3x2"));
    assert!(err("zeros(3000, 3000, 3000)").contains("too large"));
    assert!(err("a = 1; a(1e6, 1e6, 1e6) = 1").contains("too large"));
    assert_eq!(ok("A = cat(3, [1 2], [3 4])"), "A(:,:,1) =\n     1  2\nA(:,:,2) =\n     3  4\n");
}

#[test]
fn tables() {
    ok(r#"
        T = table({'Kim'; 'Lee'; 'Park'}, [30; 41; 25], [1.5; 2.5; 3.25], 'VariableNames', {'Name', 'Age', 'Score'});
        assert(istable(T) && ~isstruct(T) && strcmp(class(T), 'table') && isequal(size(T), [3 3]) && height(T) == 3 && width(T) == 3)
        U = T(1, :); assert(istable(U) && isequal(size(U), [1 3]) && strcmp(U.Name{1}, 'Kim'))
        U = T(T.Age > 28, {'Name', 'Age'}); assert(isequal(U.Age, [30; 41]) && isequal(U.Properties.VariableNames, {'Name', 'Age'}))
        assert(T{2, 'Age'} == 41 && isequal(T{:, 2:3}, [30 1.5; 41 2.5; 25 3.25]) && isequal(T{2, 1}, {'Lee'}) && strcmp(T.Name{3}, 'Park'))
        T.Age(2) = 42; T{1, 'Age'} = 31; T{3, 'Name'} = {'Choi'}; T(3, 2:3) = {20, 9}; assert(isequal(T.Age, [31; 42; 20]) && strcmp(T.Name{3}, 'Choi') && T.Score(3) == 9)
        T(end+1, :) = {'Yun', 55, 4}; assert(height(T) == 4 && T{end, 'Age'} == 55); T(1, :) = []; assert(height(T) == 3 && strcmp(T.Name{1}, 'Lee'))
        T.Twice = T.Age * 2; T.Score = []; assert(isequal(T.Properties.VariableNames, {'Name', 'Age', 'Twice'}))
        T.Properties.VariableNames{3} = 'Double'; assert(T.Double(1) == 84)
        S = sortrows(T, 'Age', 'descend'); assert(isequal(S.Age, [55; 42; 20])); S = sortrows(T, {'Age'}); assert(S.Age(1) == 20)
        V = [T; {'New', 1, 2}]; assert(height(V) == 4 && isequal([T(:, 1), T(:, 'Double')].Double, T.Double))
        s = table2struct(T); assert(numel(s) == 3 && strcmp(s(2).Name, 'Choi') && isequal(struct2table(s), T))
        assert(isequal(table2cell(T(1, :)), {'Lee', 42, 84}) && isequal(cell2table({'a', 1; 'b', 2}).Var2, [1; 2]))
        L = table([1; 2; 3], {'a'; 'b'; 'c'}, 'VariableNames', {'id', 'l'}); R = table([2; 3; 4], [20; 30; 40], 'VariableNames', {'id', 'r'});
        J = innerjoin(L, R); assert(isequal(J.id, [2; 3]) && isequal(J.r, [20; 30]) && isequal(J.l, {'b'; 'c'}))
        J = outerjoin(L, R, 'MergeKeys', true); assert(isequal(J.id, (1:4)') && isnan(J.r(1)) && J.r(4) == 40 && isempty(J.l{4}))
        A = table(); A = [A; L]; assert(height(A) == 3); A.id(2) = NaN; assert(height(rmmissing(A)) == 2)
        W = varfun(@mean, L, 'InputVariables', 'id'); assert(W.mean_id == 2)
        assert(isequal(renamevars(L, 'l', 'x').Properties.VariableNames, {'id', 'x'}) && width(removevars(L, 'l')) == 1)
        n = 0; for i = 1:height(L), n = n + L.id(i); end, assert(n == 6)
    "#);
    assert!(err("T = table([1;2]); T.b = [1;2;3]").contains("2 rows"));
    assert!(err("T = table([1;2]); T(3, :)").contains("2 rows"));
    assert!(err("T = table([1;2]); T.zz").contains("no variable 'zz' (it has Var1)"));
    assert!(err("T = table([1;2]); T(1)").contains("rows and variables"));
    // a failed change leaves the table as it was
    ok("T = table([1;2], [3;4]); try, T.Var1(3) = 9; catch, end, assert(isequal(T.Var1, [1; 2]) && width(T) == 2)");
    let shown = "T =\n  2x2 table\n    이름          점수\n    __________    ____\n    {'홍길동'}      90\n    {'김'}         100\n";
    assert_eq!(ok("T = table({'홍길동';'김'}, [90;100], 'VariableNames', {'이름','점수'})"), shown);
}

#[test]
fn sheets_and_files() {
    let grid = |code: &str| match eval_formula(code, &[]).unwrap() {
        aegis_core::value::Value::Array(a) => (a.rows, a.cols, a.data.iter().map(|v| v.display()).collect::<Vec<_>>().join("|")),
        v => (1, 1, v.display()),
    };
    assert_eq!(grid("table([1;2], {'a';'b'}, 'VariableNames', {'n','t'})"), (3, 2, "n|t|1|a|2|b".into()));
    assert_eq!(grid("struct('n', {1,2}, 't', {'a','b'})"), (3, 2, "n|t|1|a|2|b".into()));
    assert_eq!(grid("containers.Map({'x','y'}, [1 2])"), (2, 2, "x|1|y|2".into()));
    assert!(eval_formula("zeros(2,2,2)", &[]).unwrap_err().contains("A(:,:,1)"));

    let folder = std::env::temp_dir().join(format!("aegis-matlab-arrays-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let r = run(
        "A = reshape(1:12, 2, 3, 2); s = struct('n', {1,2,3}, 't', {'a','b',{4}}); c = cell(1,2,2); c{1,2,2} = 'q'; e = struct('z', {}); save('x.mat', 'A', 's', 'c', 'e');
         B = A; clear A s c e; load('x.mat'); assert(isequal(A, B) && isequal(size(s), [1 3]) && isequal(s(3).t, {4}) && strcmp(c{1,2,2}, 'q') && isempty(e) && isfield(e, 'z'))
         m = containers.Map(); save('y.mat', 'A');",
        Some(&Workbook::new()),
        "Sheet1",
        FileAccess::Within(folder.clone()),
    );
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(r.error, None, "{}", r.output);
}

const VALUES: [&str; 36] = [
    "[]",
    "1",
    "0",
    "-2",
    "NaN",
    "2.5",
    "3",
    "'a'",
    "''",
    "\"s\"",
    "[\"a\" \"b\"]",
    "{}",
    "{1,'a'}",
    "{'x';'y'}",
    "zeros(2,3,2)",
    "rand(2,1,2)>.5",
    "cell(1,2,2)",
    "zeros(0,3,2)",
    "struct('a',{1,2})",
    "struct('a',5)",
    "struct('a',{})",
    "table([1;2],{'a';'b'})",
    "table()",
    "containers.Map('k',1)",
    "@sin",
    "true",
    "1:3",
    "[1 2;3 4]",
    "[1;2;3]",
    "[2 3 4]",
    "1i",
    "'descend'",
    "'all'",
    "datetime(2024,1,2)",
    "days(2)",
    "zeros(0,3)",
];

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn pick(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

/// Runs every snippet and names those that panicked.
fn none_panics(snippets: impl Iterator<Item = String>) {
    let bad: Vec<String> = snippets.filter(|code| std::panic::catch_unwind(|| run(code, None, "", FileAccess::None)).is_err()).collect();
    assert!(bad.is_empty(), "{} panics:\n{}", bad.len(), bad[..bad.len().min(40)].join("\n"));
}

/// Every built-in function with every kind of value, also where it makes no sense.
#[test]
fn no_function_panics_on_unusual_values() {
    let sources = [
        include_str!("../src/builtins/mod.rs"),
        include_str!("../src/builtins/data.rs"),
        include_str!("../src/builtins/extra.rs"),
        include_str!("../src/builtins/func.rs"),
        include_str!("../src/builtins/linalg.rs"),
        include_str!("../src/builtins/math.rs"),
        include_str!("../src/builtins/more.rs"),
        include_str!("../src/builtins/text.rs"),
        include_str!("../src/nd.rs"),
        include_str!("../src/map.rs"),
        include_str!("../src/tables.rs"),
        include_str!("../src/time.rs"),
    ];
    let name = regex::Regex::new(r#"(?m)(?:^\s*|\| )"([A-Za-z_][A-Za-z0-9_]*)""#).unwrap();
    let mut names: Vec<&str> = sources.iter().flat_map(|s| name.captures_iter(s)).map(|c| c.get(1).unwrap().as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names.retain(|n| !matches!(*n, "containers" | "end" | "for" | "while" | "if" | "break" | "return"));
    assert!(names.len() > 300, "{}", names.len());
    let mut dice = Dice(7);
    none_panics(names.iter().flat_map(|name| (0..60).map(move |k| (name, k))).map(|(name, k)| {
        let args: Vec<&str> = (0..if k < 4 { k } else { 1 + dice.pick(4) }).map(|_| VALUES[dice.pick(VALUES.len())]).collect();
        format!("{}{name}({});", ["", "[p,q]=", "[p,q,r]="][dice.pick(3)], args.join(","))
    }));
}

#[test]
fn no_subscript_panics_on_unusual_values() {
    let steps = [
        "(1)",
        "(2)",
        "(3,1)",
        "(1,2,2)",
        "(:)",
        "(:,1)",
        "(:,:,2)",
        "{1}",
        "{2,1}",
        "{1,2,2}",
        ".a",
        ".b",
        "(end+1)",
        "(end+1,:)",
        "(:,'a')",
        "{:,1}",
        "([true false])",
        "([])",
        "('k')",
        ".Properties",
        "(:,:,:)",
    ];
    let mut dice = Dice(11);
    let mut snippets = Vec::new();
    for start in VALUES {
        for a in steps {
            for b in ["", ".a", "(1)", "{1}", "(:,:,1)", ".b(2)"] {
                let value = VALUES[dice.pick(VALUES.len())];
                snippets.push(format!("x = {start}; x{a}{b}"));
                snippets.push(format!("x = {start}; x{a}{b} = {value};"));
                snippets.push(format!("x = {start}; x{a}{b} = [];"));
                snippets.push(format!("x = {start}; [x{a}{b}, y] = deal({value}); x"));
            }
        }
    }
    none_panics(snippets.into_iter());
}

#[test]
fn lines_keep_their_look_in_a_chart() {
    use aegis_core::present::{ChartKind, Mark};
    let wb = Workbook::new();
    let r = run(
        "x = 1:3; plot(x, x.^2, 'r--', [3 1 2], [9 1 4], 'bo-'), hold on, plot([5 6], [1 2], '.'), xlabel('time'), ylabel('value')
         figure, scatter(x, x), figure, stairs(x, [5 6 7]), figure, plot([1 10; 2 20], [1 2; 3 4], 'Marker', 'o', 'Color', [1 0 0])",
        Some(&wb),
        "Sheet1",
        FileAccess::None,
    );
    assert_eq!(r.error, None);
    let mut wb = wb;
    r.changes.apply(&mut wb).unwrap();
    let chart = |n: &str| wb.sheet(n).unwrap().look.charts[0].clone();
    let value = |n: &str, r, c| wb.value(n, aegis_core::value::CellCoord::new(r, c)).display();
    let shown = |n: &str| {
        let area = wb.sheet(n).unwrap().look.charts[0].data;
        (area.r0..=area.r1).map(|r| (area.c0..=area.c1).map(|c| value(n, r, c)).collect::<Vec<_>>().join(",")).collect::<Vec<_>>()
    };
    let c = chart("Figure1");
    assert_eq!(
        (c.kind, c.marks, c.x_title.as_str(), c.y_title.as_str()),
        (ChartKind::ScatterLine, vec![Mark::Line, Mark::Both, Mark::Points], "time", "value")
    );
    assert_eq!(c.colors, [Some(0xFF0000), Some(0x0000FF), None]);
    // every line in its own rows and in its own order
    assert_eq!(shown("Figure1")[1..], ["1,1,,", "2,4,,", "3,9,,", "3,,9,", "1,,1,", "2,,4,", "5,,,1", "6,,,2"]);
    assert_eq!((chart("Figure2").kind, chart("Figure2").marks.len()), (ChartKind::Scatter, 0));
    assert_eq!(shown("Figure3")[1..], ["1,5", "2,5", "2,6", "3,6", "3,7"]);
    assert_eq!(shown("Figure4")[1..], ["1,1,", "2,3,", "10,,2", "20,,4"]);
    assert_eq!(chart("Figure4").marks, [Mark::Both, Mark::Both]);
}
