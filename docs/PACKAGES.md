# AegisSheet 기능 패키지 안내

AegisSheet는 스프레드시트 코어(`aegis-core`)를 가볍고 독립적으로 유지하면서, 공식 내장 패키지(STEM·계량경제·DB·BI·Stata·MATLAB·AI 연결)와 제3자 패키지(WASM 함수·외부 프로세스 도구)를 모듈 방식으로 제공합니다.

---

## 1. 기능 프로필 (화면만 정리, 계산은 막지 않음)

데스크톱 앱의 **파일 → 설정 → 기능 패키지**(리본에서는 **도구 → 기능 패키지**), 설치 마법사(Inno Setup)의 초기 프로필 선택, 또는 CLI/MCP의 `--profile` / `--packages` 옵션으로 메뉴와 함수 자동 완성에 표시할 패키지를 고를 수 있습니다.

| 프로필 | 활성 패키지 | 적합한 용도 |
|---|---|---|
| **기본 (`basic`)** | Core | 가벼운 일반 스프레드시트 작업 |
| **연구 (`research`)** | Core + STEM + Economics + Stata + MATLAB | 과학·공학·금융·계량경제 모형, 통계 명령과 행렬 스크립트 |
| **사무 (`office`)** | Core + DB + BI | 관계형 표 관리, 대시보드·보고서 |
| **전체 (`all`, 기본값)** | Core + AI + STEM + Economics + DB + BI + Stata + MATLAB | 모든 기능 표시 |

- **계산은 절대 막지 않습니다**: 꺼진 패키지의 함수(`=ODE.SOLVE(...)`, `=ECON.ARIMA(...)` 등)가 들어 있는 파일을 열면 결과는 그대로 계산되고, 셀 왼쪽 위에 **주황 표시**와 상태 표시줄 안내가 나타납니다.
- **보안·감사·게이트키퍼는 항상 코어**: AI 패키지를 꺼도 MCP 게이트키퍼의 권한 토큰, 암호화 열 마스킹, 프롬프트 인젝션 검사, 초안 승인 절차는 절대 비활성화되지 않습니다.
- 설정은 `%LOCALAPPDATA%\AegisSheet\settings.txt`의 `packages=core,stem,...` 한 줄에 저장됩니다.

---

## 2. 패키지가 없는 PC에서의 파일 보존 규칙

1. **수식 결과 캐시(`formula_cache`)**: `.aegis`(v2/v3)는 수식 원문과 함께 마지막 계산 값(스칼라 및 동적 배열 스필 포함)을 저장합니다. 해당 패키지가 설치되지 않은 PC에서 열면 `#NAME?` 대신 **마지막 계산 값을 유지**하고 셀 왼쪽 위 **파랑 표시**(`패키지 필요: ...`)를 보여 주며, 다시 저장해도 수식과 캐시 값이 손실되지 않습니다. 단, **암호화된 열을 읽는 수식의 결과는 저장하지 않습니다**(다른 수식을 거쳐 읽는 경우 포함). 평문이 파일에 남기 때문입니다. 열 때 다시 계산하며, 필요한 패키지가 없으면 `#NAME?`이 됩니다.
2. **패키지 전용 데이터 칸(`extensions`)**: 통합 문서와 시트에 `extensions: { "<id>": { "version": "...", "data": ... } }`를 둡니다. DB 표/관계 정의(`"db"`), BI 대시보드/KPI/슬라이서 배치(`"bi"`) 등이 여기에 저장되며, 패키지가 없는 환경에서도 그대로 보존됩니다.
3. **필요 패키지 목록(`requires`)**: 통합 문서가 참조하는 패키지 목록(`[{"id":"stem","min":"2.0"}]`)을 자동 기록하고 열 때 누락 패키지를 안내합니다.
4. **1.x 호환성**: 새 필드는 1.x 읽기 코드가 안전하게 무시하도록 설계되었으며, 실제 1.x 바이너리(`aegis_cli.exe`)로 교차 검증되었습니다.
5. **Excel(`.xlsx`/`.xlsm`) 내보내기 옵션**: 패키지 수식이 포함된 문서를 Excel로 저장할 때 다음 세 가지 중 선택할 수 있습니다(CLI: `aegis convert --package-formulas keep|notes|sheet`).
   - `notes`: 계산된 값을 내보내고 수식 원문은 셀 메모에 보존 (권장)
   - `sheet`: 계산된 값을 내보내고 수식 원문은 숨은 시트 `_AegisFormulas`에 보존
   - `keep`: 수식과 캐시 값을 그대로 유지. 이때 파일을 열자마자 전부 다시 계산하라는 표시(`fullCalcOnLoad`)를 쓰지 않고 `fileVersion`을 넣으므로 저장된 값이 보이지만(Excel 2016에서 확인), Excel이 그 셀을 다시 계산하면 `#NAME?`이 됩니다. CLI는 그런 수식이 몇 개인지 알려 줍니다.
   - `CONVERT_FX`, `CONVERT_UNIT`, `STRIP_UNIT`, `UNIT`과 WASM 사용자 함수처럼 Excel에 없는 코어 함수도 같은 방식으로 다룹니다. 반대로 `MMULT`, `MDETERM`, `MINVERSE`, `MUNIT`은 Excel에도 있으므로 항상 수식으로 내보냅니다.

---

## 3. 공식 내장 패키지

### 3.1 STEM (`aegis-stem-fns`, 62개 함수)
미분방정식·PDE, 몬테카를로, 선형대수, 최적화·LP, 금융(블랙-숄즈·VaR·효율적 투자선), 미적분, 민감도, 통계, 2D 트러스 FEM. 자세한 목록은 [docs/STEM.md](STEM.md) 참고.

### 3.2 계량경제학 Economics (`aegis-econ`, 11개 함수)

| 함수 | 설명 |
|---|---|
| `ECON.ARIMA(series, p, d, q, [horizon])` | ARIMA(p,d,q) 모형 추정(CSS + Nelder-Mead), AIC/BIC 및 다단계 예측 |
| `ECON.ADF(series, [lags], [trend])` | Augmented Dickey-Fuller 단위근 검정 (`"none"`, `"c"`, `"ct"`) |
| `ECON.KPSS(series, [trend], [lags])` | KPSS 정상성 검정 (`"c"`, `"ct"`, Newey-West Bartlett 대역폭) |
| `ECON.REGRESS_HC(y, X, [hc_type])` | 이분산 강건 표준오차(HC0/HC1/HC2/HC3) OLS 회귀 |
| `ECON.REGRESS_CLUSTER(y, X, clusters)` | 군집 강건 표준오차(CR1) OLS 회귀 |
| `ECON.PANEL_FE(y, X, entities, [times])` | 1-way 개체 고정효과 및 2-way 개체+시간 고정효과(비균형 패널 지원) |
| `ECON.HPFILTER(series, [lambda])` | Hodrick-Prescott 추세·순환 분해 (O(n) 오대각 LDLᵀ 솔버; 분기=1600, 연=100, 월=14400) |
| `ECON.LAG(series, [k], [fill])` | k기 시차. 음수는 앞당기며, 범위를 벗어난 자리만 fill로 채웁니다. 원본의 빈칸은 그대로 이동합니다. |
| `ECON.DIFF(series, [d], [seasonal_s])` | seasonal_s 간격으로 d차 차분합니다. 빼는 두 값 중 하나라도 비어 있으면 결과도 빈칸입니다. |
| `ECON.ACF(series, [max_lag])` | 자기상관함수(ACF)와 95% 신뢰 구간 |
| `ECON.PACF(series, [max_lag])` | 편자기상관함수(PACF, Durbin-Levinson) |

그 밖의 ECON 함수는 숫자 범위에 빈 셀이 있으면 오류를 반환합니다. 분석 전에 누락된 기간과 회귀 변수의 빈칸을 확인하세요.

### 3.3 데이터베이스 — Access 방식 (`aegis-db`, 7개 함수 + 도구)

시트를 표로 지정하면 Access처럼 관계·쿼리·폼·보고서를 쓸 수 있습니다. SQL은 내장 SQLite 엔진이 실행합니다.

- **파일 가져오기·내보내기**: Access(`.accdb`/`.mdb`, 암호 파일 포함)와 SQLite 파일의 표·열 형식·기본 키·관계·저장 쿼리를 가져옵니다. SQLite 파일로 내보낼 수 있습니다. 원본 데이터베이스 파일은 바꾸지 않습니다. `.accdb` 쓰기는 지원하지 않습니다(`.xlsx`로 저장하면 Access에서 가져올 수 있습니다).
- **스키마 & 무결성**: 열 형식·`NOT NULL`·`UNIQUE`·복합 `PRIMARY KEY`·복합 `FOREIGN KEY`(`ON DELETE`/`ON UPDATE` 제한·연쇄·NULL)를 검사합니다(`Workbook.extensions["db"]`). Access 파일의 **필수** 속성은 `NOT NULL`로, 단순한 기본값은 열 기본값으로 가져오고, 옮기지 못한 기본값이나 규칙은 가져올 때 알려 줍니다.
- **자동 번호**: Access의 자동 번호 열과 SQLite의 `INTEGER PRIMARY KEY` 열은 비워 두면 그 열의 가장 큰 수 다음 번호를 매깁니다. 승인을 기다리는 초안의 번호도 셉니다.
- **조회 쿼리**: 조인·하위 쿼리·그룹·창 함수를 포함한 `SELECT`, 저장 쿼리, `:이름` 또는 `PARAMETERS` 매개 변수 쿼리, `TRANSFORM … PIVOT` 크로스탭. `SUM`/`AVG`는 10진수로 정확히 더합니다.
- SQLite의 실수 범위에서 원래 자릿수를 보존할 수 없는 `Decimal128` 값은 조회 엔진이 별도로 보존합니다. 집계 안의 산술식이나 `CAST(... AS REAL)`은 SQLite의 정밀도를 따릅니다.
- **Access SQL 호환**: Access가 저장 쿼리에 쓰는 `[SELECT …]. AS x` 하위 쿼리, `TOP n`, `#2026-01-31#` 날짜, `&` 문자열 연결, `LIKE '*?'`, `Nz` `Left` `Right` `Mid` `Len` `UCase` `LCase` `Format` `IsNull` `Int` `Now()` `Date()` `First` `Last` `StDev` `Var` 등.
  - 연산자: `/`는 항상 소수로 나눕니다(`7/2` = 3.5). 몫은 `\`, 나머지는 `Mod`, 거듭제곱은 `^`입니다.
  - `TOP n`과 `TOP n PERCENT`(행 수는 올림)가 됩니다. `WHERE n IN (SELECT TOP 50 PERCENT n FROM 표 AS b WHERE b.그룹=a.그룹 ORDER BY n)`처럼 그룹마다 고를 수도 있습니다. Access와 달리 마지막 순위가 같은 행을 더 붙이지는 않습니다.
  - **큰따옴표는 글자입니다**: `IIf([재직],"재직","퇴사")`의 `"재직"`은 같은 이름의 열이 있어도 글자입니다. 열 이름은 `[대괄호]`나 `` ` ``로 묶습니다.
  - **예는 −1, 아니요는 0입니다**: 조건을 값으로 쓰면(`SUM(급여>5000)`, `재직+1`) Access와 같은 부호가 나옵니다. 조건은 `재직=True`나 `재직=-1`로 적고, 예/아니요 열을 그대로 조회하면 `TRUE`/`FALSE`로 보입니다.
  - `DLookup` `DCount` `DSum` `DAvg` `DMin` `DMax` `DStDev` 등 도메인 함수, `> ALL (…)`·`= ANY (…)`·`SOME`, `Partition`, 시각 상수 `#13:45:10#`이 됩니다.
  - 날짜: `[끝] - [시작]`은 날짜 수, `날짜 + 30`은 30일 뒤입니다. `DateDiff` `DateAdd` `DatePart` `DateSerial` `Weekday` `WeekdayName` `MonthName` `Hour` `Minute` `Second` `CDate` `IsDate`를 씁니다.
  - 글자·값: `InStr` `InStrRev` `StrReverse` `StrConv` `StrComp` `String` `Chr` `Asc` `Fix` `Sgn` `Log`(자연로그) `Exp` `CBool` `CCur` `Choose` `Switch` `IIf`. `Format`은 셀 서식과 같은 형식과 `Percent`, `Short Date` 같은 이름을 받습니다.
  - `LIKE`의 `#`(숫자 한 자)와 `[a-c]`, `[!a]`도 됩니다. `Round`는 Excel처럼 0.5를 올립니다(Access는 짝수 쪽으로 맞춥니다).
- 문자열을 연결하기 전에 산술식을 계산합니다. `1 + 2 & '원'`은 `3원`입니다. `&` 양쪽이 모두 NULL이면 NULL을 반환하고 한쪽만 NULL이면 빈 문자열로 처리합니다.
- **실행 쿼리**: `INSERT`/`UPDATE`/`DELETE`는 무결성을 먼저 검사한 뒤 **초안 브랜치(`draft/db-...`)**로 만들고 사람이 승인합니다(화면의 AI 초안 검토 또는 `aegis draft`). 가져오기와 승인은 감사 기록에 남습니다. 암호화 열은 쓰기를 거부하고, 조회에서는 `****`로만 보이며 조건에 쓸 수 없습니다. `SELECT … INTO 새표`는 새 시트를 만듭니다.
- **폼·보고서**: 레코드 추가·수정·삭제 폼, 그룹 머리글·소계·총계 보고서(수식으로 계산. 암호화 열의 소계와 총계는 `****`), 피벗 + 차트 보고서.
- **함수**: `DB.LOOKUP` `DB.COUNT` `DB.SUM` `DB.EXISTS` `DB.UNIQUE_CHECK`, `DB.SQL(쿼리, 범위1, ...)`(범위는 `t1`, `t2`, … 표, 첫 범위는 `t`), `DB.CROSSTAB(범위, 행필드, 열필드, 값필드, [집계])`. 범위의 첫 행이 제목입니다. CSV처럼 제목이 열 이름에만 있는 시트의 범위는 열 이름을 제목으로 쓰고 첫 행부터 데이터로 읽습니다(`STATA.RUN`도 같습니다).
- **메뉴**: 데이터 → 관계형 데이터베이스 (DB). `.accdb`/`.mdb`/`.sqlite` 파일은 **열기**로도 새 통합 문서가 됩니다.
- 시트 탭을 오른쪽 클릭하고 **DB 표 지정 해제**를 선택하면 표 정의를 제거하고 머리글, 행 데이터, 저장 쿼리는 유지합니다. 다른 표에서 외래 키로 참조 중이면 먼저 그 관계를 해제해야 합니다.
- **CLI**:

```text
aegis db import shop.aegis shop.accdb               (암호는 AEGIS_DB_PASSWORD 또는 --db-pass-env 이름)
aegis db tables shop.aegis
aegis db query shop.aegis "SELECT TOP 5 * FROM Orders WHERE amount > :min" --param min=1000
aegis db write shop.aegis "UPDATE Orders SET amount = amount * 2 WHERE id = 1"
aegis draft shop.aegis                              (대기 중인 초안 목록)
aegis draft shop.aegis approve draft/db-... --reviewer 김검토
aegis db make-table shop.aegis "SELECT region, SUM(amount) AS total INTO ByRegion FROM Orders GROUP BY region"
aegis db group-report shop.aegis --source Orders --group region --total amount --out-sheet Report
aegis db export shop.aegis shop.sqlite
aegis db check shop.aegis
```

**하지 않는 것**: Access의 폼·보고서 디자인과 VBA·매크로 실행, 여러 사용자 동시 쓰기.

### 3.4 비즈니스 인텔리전스 BI (`aegis-bi`, 6개 함수 + 대시보드)
- **함수**: `BI.GROWTH`, `BI.SHARE`, `BI.KPI_STATUS`, `BI.FILTERED_SUM`, `BI.FILTERED_AVG`, `BI.FILTERED_COUNT`
- `BI.FILTERED_SUM`과 `BI.FILTERED_AVG`에 두 번째 조건을 쓸 때는 조건 범위와 비교값을 함께 넣으세요. 평균을 구할 때 빈 셀은 제외하고 숫자 0은 포함합니다. 슬라이서를 변경해도 직접 숨긴 행은 숨긴 상태를 유지합니다.
- **대시보드 시트(`Sheet.extensions["bi"]`)**: KPI 카드(수식 + 목표 대비 증감률 배지), 여러 차트와 피벗을 동시에 제어하는 **다중 차트 슬라이서**(클릭 시 공용 폼으로 필터 선택, 암호화 열은 차단), 초 단위 **자동 새로 고침** 타이머.
- **데이터 → BI 대시보드**에서 슬라이서 필터를 한 번에 해제하거나 KPI 카드와 슬라이서를 개별 삭제할 수 있습니다. 슬라이서 제어 셀은 선택 사항입니다. 지정할 때는 현재 시트의 빈 셀 주소를 입력합니다. 자동 새로 고침은 시트별로 설정하며 0초로 설정하면 수동으로만 갱신됩니다.
- 일반 시트로 돌아가려면 시트 탭을 오른쪽 클릭하고 **BI 지정 해제 및 일반 시트로 전환**을 선택합니다. KPI 카드와 슬라이서를 제거하고 슬라이서가 적용한 필터를 해제합니다. 선택값이 담긴 제어 셀은 전체를 뜻하는 `*`로 돌아갑니다. 일반 차트와 셀 수식, 서식은 유지됩니다. `Ctrl+Z`로 대시보드를 복원할 수 있습니다.
- **CLI**: `aegis template bi --output bi.aegis`, `aegis bi refresh <file.aegis> [--slicer ID --select 값1,값2]`.

### 3.5 통계 — Stata 방식 (`aegis-stata`, 함수 1개 + 명령 창)

시트를 데이터 세트로 읽어 Stata 문법 명령을 실행합니다. Stata 프로그램은 필요 없습니다.

| 분류 | 명령 |
|---|---|
| 데이터 | `use` `save` `import delimited/excel` `export delimited/sheet` `describe` `list` `count` `generate` `replace` `egen` `drop` `keep` `rename` `sort` `gsort` `order` `label` `format` `encode` `decode` `destring` `tostring` `recode` `collapse` `reshape` `expand` `split` `separate` `stack` `xpose` `fillin` `tsfill` `sample` `mvencode` `mvdecode` `merge` `append` `duplicates` `preserve` `restore` `assert` `isid` `levelsof` `misstable summarize` `contract` `cumul` `winsor2` `tempvar` `set obs/seed` `input … end` `xtile` |
| 기술통계·검정 | `summarize` `centile` `codebook` `inspect` `tabulate`(`chi2` `exact`) `tab1` `tab2` `table` `tabstat` `xtsum` `correlate` `pwcorr` `spearman` `ktau` `ttest`(`unpaired` `unequal`) `sdtest` `prtest` `oneway` `ranksum` `kwallis` `signrank` `sktest` `swilk` `ci` `dfuller` `return list` |
| 추정 | `regress`(robust·cluster) `ivregress 2sls` `logit` `logistic` `probit` `ologit` `oprobit` `mlogit` `poisson` `nbreg` `glm`(분포·연결 함수) `tobit` `qreg` `rreg` `areg` `reghdfe`(고정효과 여러 개, 강건·군집 표준오차) `anova` `cnsreg`(`constraint`로 정한 제약) `xtset`+`xtreg fe/re` `mixed`(임의 절편·기울기) `sureg` `prais` `tsset`(`delta()`) `newey` `arima`(전체 최대우도, `vce(opg)`·`vce(oim)`, 빠진 시점은 시간 간격대로) `pca` `stepwise` |
| 반복 추정 | `bootstrap` `jackknife` `permute` `simulate` `statsby` 접두 명령, `bsqreg` |
| 추정 후 | `predict`(`xb` `residuals` `rstandard` `rstudent` `leverage` `cooksd` `dfits` 등) `test` `testparm` `lincom` `nlcom` `margins`(그룹 평균 예측, `dydx()`) `hausman` `estat vif/hettest/ic/ovtest/classification` `lroc` `roctab` `estimates store/table` `eststo` `esttab`(화면 표. 이름을 적지 않으면 `eststo`로 저장한 모형, 없으면 마지막 모형) `outreg2`(시트로 저장) |
| 행렬 | `matrix A = (1,2\3,4)`, `'` `*` `#` `inv()` `det()` `trace()` `diag()` `cholesky()` 등, `matrix list/rownames/colnames`, `matrix accum`, `symeigen` `svd`, `e(b)` `e(V)` `r(table)`, `mkmat` `svmat` |
| 프로그램 | `program define … end`(`rclass` `eclass`), `args` `syntax` `marksample` `tokenize` `gettoken` `confirm` `return`/`ereturn`, `postfile`/`post`, `while` `continue` `exit` |
| 문법 | 명령 줄임말, `if`/`in`, `by`/`bysort`, `i.`·`c.`·`#`·`##`, `L.`·`D.`·`F.`, `local`/`global`/`scalar`, `foreach`/`forvalues`/`if`, `display`, `_n` `_N` `r()` `e()` `_b[]` `_se[]`, 날짜 상수 `td(01jan2024)` `tm(2024m3)` `tq(2024q1)`, 날짜 함수 `date` `mdy` `mofd` `qofd` `dofm` `ym` `clock` 등과 `%td` `%tm` `%tq` `%tdCCYY-NN-DD` 서식 |
| 그림 | `histogram` `scatter` `line` `connected` `tsline` `kdensity` `lowess` `lfit` `qfit` `graph bar`, 겹쳐 그리기 `twoway (scatter y x) (lfit y x)`와 `\|\|`, `title()` `xtitle()` `ytitle()` `mcolor()` `lcolor()` → 시트 차트 |

- **`import delimited`**: `delimiters()` `varnames()` `rowrange()` `colrange()` `stringcols()` `numericcols()` `case()`를 받습니다. Stata처럼 CSV의 날짜는 글자로 읽으므로 `generate d = date(날짜, "YMD")`로 바꿉니다. 시트에서 읽는 날짜는 날짜입니다.
- **명령 창**: 데이터 → Stata 명령 창. 첫 명령은 지금 보는 시트를 읽습니다. 데이터는 메모리에 남으므로 시트를 고친 뒤에는 `use 시트이름, clear`로 다시 읽습니다. `save 시트이름, replace`로 시트에 다시 씁니다.
- **함수**: `=STATA.RUN(A1:C20, "regress y x1 x2")` — 첫 행이 변수 이름인 범위에 명령을 실행해 결과 표를 돌려줍니다.
- **CLI**: `aegis stata analysis.do --book data.xlsx [--sheet 이름] [--output 결과.aegis]`. `.dta`·`.csv` 읽기·쓰기는 CLI에서 do 파일이 있는 폴더 안에서만 됩니다.

**하지 않는 것**: Mata, ado 패키지 설치, 가중치(`[aw=]` 등)와 설문 분석(`svy`), `mixed`의 교차 임의 효과, `anova`의 내포 항, `reghdfe` 뒤의 `predict`·`margins`, `nbreg`의 `dispersion(constant)`, `graph combine`·`graph export`와 그래프의 세부 옵션(겹쳐 그린 막대는 테두리만 나옵니다). 결과 수치는 Stata와 같은 공식을 씁니다. Stata 프로그램으로 직접 대조하지는 않았고, 공개 자료(Grunfeld)의 Stata 공식 출력(`xtreg` `hausman`)과 scipy·numpy 계산값으로 확인합니다.

### 3.6 행렬 언어 — MATLAB 방식 (`aegis-matlab`, 함수 1개 + 명령 창)

MATLAB 문법 스크립트를 실행합니다. MATLAB 프로그램은 필요 없습니다.

`A = [1 2; 3 4]`일 때 `sum(A)`는 열별 합 `[4 6]`, `sum(A,2)`는 행별 합 `[3; 7]`, `sum(A,'all')`은 전체 합 `10`을 반환합니다. `mean(A,'all')`, `std(A,0,'all')`, `max(A,[],'all')`도 전체 원소를 대상으로 합니다.

| 분류 | 내용 |
|---|---|
| 문법 | 행렬 `[ ]`, `:` 범위, 색인·`end`·논리 색인·삭제, 요소별 연산, `if`/`for`/`while`/`switch`/`try`, 사용자 `function`, 익명 함수, 셀 배열, 구조체와 구조체 배열(`s(2).a = 5`, `[s.a]`), `containers.Map`, 3차원 이상 배열(`A(:,:,2)`), 표(`table`), 복소수 |
| 수학 | `\` `inv` `det` `eig` `svd` `qr` `lu` `chol` `expm`, 통계, `polyfit`/`polyval`/`roots`, `interp1`/`spline`, `trapz`/`integral`, `histc`, `magic`, `null`, 비트 연산(`bitand` 등), 분포 함수(`normcdf` `tcdf` `chi2cdf` `fcdf` `binocdf` `poisscdf`와 역함수·밀도), `fzero` `fminsearch` `fminbnd` `ode45`, `fft`/`ifft`, `cov` `corr` `corrcoef` `histcounts` `normalize` `zscore` `bounds` `maxk` `mink` `nchoosek`, `union` `intersect` `setdiff` `setxor` |
| 회귀·최적화 | `regress`(신뢰 구간·이상치 구간·R²·F·p) `fitlm` `linprog` `quadprog` `lsqnonneg` `fsolve` |
| 재무 | `irr` `xirr` `pvvar` `fvvar` `pvfix` `fvfix` `payper` `amortize` `blsprice` |
| 다차원·모음 | `cat` `permute` `squeeze` `reshape` `repmat` `pagemtimes` `ndgrid`, 차원을 지정한 집계(`sum(A,3)`, `mean(A,[1 2])`), `keys` `values` `isKey` `remove`, `struct2cell` `cell2struct` `orderfields` `arrayfun` `cellfun` |
| 표·묶음 | 색인 `T(1:3,:)` `T{:,'이름'}` `T(T.나이>30,:)`, 행·열 추가와 삭제, `T.Properties.VariableNames`, `table` `array2table` `table2array` `struct2table` `cell2table` `sortrows` `head` `innerjoin` `outerjoin` `varfun` `height` `width` `groupsummary` `findgroups` `splitapply` `join` `accumarray` `ismember` `unique` `fillmissing` `rmmissing` |
| 문자열 | `"큰따옴표"`는 문자열 배열, `'작은따옴표'`는 문자 배열. `+`로 잇기, `strlength` `split` `replace` `erase` `extractBefore` `extractAfter` `pad`, `sprintf` `fprintf` `disp` `num2str` `strsplit` `strjoin` `regexp` `regexprep` |
| 날짜 | `datetime`(`'InputFormat'` `'ConvertFrom'`) `days` `hours` `minutes` `calmonths` `calyears` `dateshift` `datenum` `datestr` `year` `month` `weekday` `eomday` `duration` `isbetween`, 날짜끼리 빼기와 `시작:calmonths(1):끝` |
| 통합 문서 | `readmatrix` `readcell` `readtable`, `writematrix` `writecell` `writetable` (`'Sheet1!A1:C9'`) |
| 그림 | `plot`(`'r--o'` 같은 선·표식·색 지정, 점선은 실선으로 나옵니다) `scatter` `stairs` `bar` `histogram` `title` `xlabel` `ylabel` `legend` → 시트 차트(분산형, 축 제목 포함) |

- **명령 창**: 데이터 → MATLAB 명령 창. 변수와 함수는 다음 실행에도 남습니다.
- **함수**: `=MATLAB.EVAL("x \ y", A1:B2, C1:C2)` — 인수는 `x1`, `x2`, …(처음 셋은 `x`, `y`, `z`)로 받고 마지막 값을 돌려줍니다.
- **CLI**: `aegis matlab script.m --book data.xlsx [--output 결과.aegis]` 또는 `--code "..."`. `.mat`(v5)·`.csv` 읽기·쓰기는 CLI에서 스크립트 폴더 안에서만 됩니다.

- **저장**: `.mat`에는 3차원 이상 배열과 구조체 배열도 저장합니다. 표는 구조체로 저장하고 `containers.Map`은 저장하지 않습니다. 시트에는 `A(:,:,1)`처럼 한 장씩 씁니다.

**하지 않는 것**: 툴박스(위에 적은 함수는 됩니다), Simulink, `classdef`, MEX, 행 이름이 있는 표, `dictionary`, 정수형 연산 규칙. 모르는 옵션은 무시하지 않고 오류로 알립니다. `ode23`·`ode113`은 `ode45`와 같은 풀이를, `ode15s`·`ode23s`는 음해법을 씁니다.

### 3.7 스크립트와 쿼리의 안전 규칙

1. 명령 창·수식·AI(MCP)에서 실행하는 스크립트는 **파일을 읽거나 쓸 수 없습니다.** CLI만 스크립트 폴더 안의 상대 경로를 허용합니다.
2. **암호화 열은 어느 엔진에도 평문으로 넘기지 않습니다.** 읽을 때 빠지거나 `****`이고, 쓰기는 거부합니다.
3. 스크립트는 통합 문서를 직접 고치지 않고 변경 묶음을 돌려줍니다. 데스크톱 앱은 실행 취소 한 번으로 되돌릴 수 있게 적용하고 변경 기록에 남기며, AI가 실행하면 **초안**으로만 올립니다. 오류가 나면 아무것도 바꾸지 않습니다.
4. 반복 횟수·행렬 크기·실행 시간에 상한이 있습니다.

---

## 4. 제3자 패키지 형식 및 보안 모델 (`aegis-packages`)

설치 경로는 사용자별 `%LOCALAPPDATA%\AegisSheet\packages`(관리자 권한 불필요)이며, ZIP 꾸러미 해제 시 `.aegis`/`.xlsx`와 동일한 ZIP bomb·zip-slip 차단을 적용합니다.

### 4.1 꾸러미 구조
```text
<id>-<version>.zip
  manifest.json      id, name, version, publisher, public_key, requires_core,
                     kind ("wasm" | "process"), entry, functions[], commands[],
                     formats[], permissions[], sha256{}
  signature          manifest.json 원문 바이트에 대한 Ed25519 서명(128자리 hex)
  module.wasm        (kind = "wasm")
  bin/<id>.exe       (kind = "process")
  docs/README.md     사용 안내 (MCP get_guide가 자동으로 함께 표시)
```

### 4.2 Ed25519 서명과 신뢰 저장소
- `aegis pkg keygen`으로 Ed25519 키 쌍을 만들고, `aegis pkg trust <publisher> <public_key_hex>`로 `%LOCALAPPDATA%\AegisSheet\packages\trusted_keys.json`에 게시자 공개 키를 등록합니다.
- 위조·변조된 서명이나 SHA-256 불일치는 **항상 거부**됩니다.
- 신뢰 저장소에 없는 키나 미서명 패키지는 사용자가 명시적으로 허용(`--allow-untrusted` 또는 GUI 확인 체크)해야만 설치됩니다.

### 4.3 WASM 함수 패키지 (`kind = "wasm"`) 및 `ArrayF64` 호출 규약
WASM 패키지는 연료(명령 수)·메모리 상한이 강제되는 샌드박스에서 격리 실행되며 파일·네트워크 접근 권한이 없습니다. `manifest.json`의 `functions[]`에 선언된 함수가 등록부에 올라가므로 `=MYPKG.FN(...)`처럼 일반 수식으로 호출합니다.

지원 ABI:
- `f64` (`Float64`): 스칼라 `(f64, ...) -> f64`
- `decimal` (`Decimal128Scaled`): `10^9` 스케일 정수 `(i64, ...) -> i64`
- **`array_f64` (`ArrayF64`) — 배열/행렬 선형 메모리 호출 규약**:
  1. WASM 모듈은 선형 메모리 `"memory"`를 export해야 합니다.
  2. 호스트는 각 배열 인수(스칼라도 1×1 배열로 승격)를 메모리 `base_ptr`(기본 `4096` 이후 8바이트 정렬)에 **행 우선(row-major) 리틀엔디안 `f64` 배열**로 기록합니다.
  3. 함수 시그니처는 다음 두 가지 중 하나입니다:
     - **배열 반환**: `(ptr0: i32, rows0: i32, cols0: i32, ..., out_ptr: i32) -> i32`
       모듈은 `out_ptr`에 `[out_rows: u32 (LE)][out_cols: u32 (LE)][data: f64[out_rows * out_cols] (LE)]`를 쓰고, `out_ptr`(또는 `0` 이상의 상태 코드; 음수는 오류)을 반환합니다.
     - **스칼라 반환**: `(ptr0: i32, rows0: i32, cols0: i32, ...) -> f64`
       배열 인수를 받아 단일 `f64` 결과를 반환합니다.

### 4.4 외부 프로세스 패키지 (`kind = "process"`) JSON-RPC 프로토콜

> **보안 안내**: 외부 프로세스 패키지는 **사용자 권한으로 실행됩니다(샌드박스 격리 아님)**. `manifest.json`의 `permissions[]`는 샌드박스 강제가 아니라 **사용자 동의 및 감사 로그 근거**입니다. 격리가 필요한 계산 함수는 반드시 WASM 패키지를 사용하세요.

호스트는 `bin/<id>.exe --aegis-extension`을 숨은 창(`CREATE_NO_WINDOW`)으로 실행하고, MCP 서버와 동일한 stdio JSON-RPC 2.0 프레이밍(개행 구분 또는 `Content-Length`)으로 통신합니다.

| 메서드 | 용도 | 비고 |
|---|---|---|
| `initialize` | 프로토콜·코어 버전 협상 | `protocolVersion: "aegis-ext/1.0"` |
| `functions/call` | 순수 함수 묶음(batch) 호출 | `pure: true` 함수만 수식 허용, 결정적 결과 캐시, 제한 시간 초과 시 `#N/A` + 진단 사유 |
| `form/describe` | 명령용 선언적 폼 JSON 반환 | 앱의 공용 폼(`win/form.rs`)이 직접 렌더링(패키지가 자체 창을 띄우지 않음) |
| `command/run` | 메뉴 명령 실행 | 암호화 열은 `<REDACTED:ENCRYPTED>`로 마스킹; 반환된 셀 패치는 `draft/ext-...` 초안 브랜치로 스테이징 |
| `format/import` / `format/export` | 사용자 지정 파일 형식 입출력 | 암호화 열은 내보내기 시 마스킹 |

모든 외부 프로세스 호출은 SHA-256 해시 체인 감사 로그에 기록됩니다.
