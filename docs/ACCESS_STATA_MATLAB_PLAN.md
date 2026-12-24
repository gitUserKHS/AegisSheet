# Access · Stata · MATLAB 기능 패키지 계획서

작성: 2026-12-11. 대상 브랜치: `feature/packages`.
요청의 "matlib"은 **MATLAB**으로 해석했습니다.

## 1. 목표

지금 있는 `db`(함수 5개)와 `econ`(함수 11개)은 계산 함수 모음에 가깝습니다. 이번에는 각 제품을 쓰는 **작업 방식**을 넣습니다.

| 패키지 | 사용자가 하는 일 | 상태 |
|---|---|---|
| `db` — 데이터베이스(Access 방식) | `.accdb` 열기, SQL 쿼리(저장·매개 변수·크로스탭·실행 쿼리), 레코드 폼, 그룹 보고서 | 기존 패키지 확장 |
| `stata` — 통계 명령(Stata 문법) | 명령 창·do 파일로 데이터 정리와 회귀, `.dta` 읽기·쓰기 | 새 패키지 `aegis-stata` |
| `matlab` — 행렬 스크립트(MATLAB 문법) | `.m` 스크립트, 행렬 계산, 그림, `.mat` 읽기·쓰기 | 새 패키지 `aegis-matlab` |

세 패키지 모두 같은 네 곳에서 씁니다: **셀 수식, 명령 창(GUI), CLI, MCP(AI)**.

## 2. 외부 라이브러리

직접 만드는 것보다 확실히 나은 곳에만 씁니다. `aegis-core`, `aegis-stem`, `aegis-io`, `aegis-security`, `aegis-econ`은 지금처럼 표준 라이브러리만 씁니다.

| 라이브러리 | 쓰는 곳 | 이유 | 라이선스 |
|---|---|---|---|
| `rusqlite` 0.37 (SQLite 내장 빌드) | db | 조인·하위 쿼리·창 함수까지 되는 검증된 SQL 엔진. 지금의 손으로 만든 INSERT/UPDATE 해석기를 대체 | MIT (SQLite는 퍼블릭 도메인) |
| `jetdb` 0.4 | db | Access 드라이버 설치 없이 `.mdb`/`.accdb`의 표·키·관계·저장 쿼리를 읽음 | MIT/Apache-2.0 |
| `dta` 0.6 | stata | Stata `.dta` 102~119 읽기·쓰기 | MIT |
| `rustfft` 6, `num-complex` 0.4 | matlab | FFT, 복소수 | MIT/Apache-2.0 |
| `regex` 1 | matlab, stata | 정규식 함수 (`regexp`, `regexprep`, `regexm` 등) | MIT/Apache-2.0 |

**검토하고 쓰지 않기로 한 것**
- `runmat`(MATLAB 문법 런타임): GPU·JIT·GUI까지 딸려 와서 너무 크고, 파일·시스템 접근을 우리가 통제하기 어렵습니다. 필요한 문법을 직접 만듭니다.
- 선형대수 라이브러리: `aegis-stem`에 LU·QR·SVD·고윳값이 이미 있어 STEM 함수와 같은 결과를 내도록 재사용합니다.

**그에 따른 변화**
- 최소 Rust 버전(MSRV)을 1.80 → **1.87**로 올립니다(`jetdb`, `dta`가 요구). 배포 파일 사용자에게는 영향이 없습니다.
- SQLite 때문에 빌드에 C 컴파일러가 필요합니다(Windows는 MSVC Build Tools, Linux는 gcc).
- 배포 꾸러미에 `THIRD_PARTY_NOTICES.md`(라이선스 고지)를 넣습니다.

## 3. 공통 원칙

1. **엔진은 통합 문서를 직접 고치지 않습니다.** 결과를 "변경 묶음"(셀 값, 새 시트, 차트)으로 돌려주고, 적용 방식은 호스트가 정합니다.
   - GUI: 한 번의 실행 취소 단위로 적용
   - CLI: 적용해 `--output`에 저장
   - MCP(AI): **초안 브랜치**로만 올리고 사람이 승인
2. **암호화 열은 어느 엔진에도 넘기지 않습니다.** 읽으면 오류 또는 제외, 쓰기는 거부합니다.
3. **파일 접근은 기본 차단.** 수식·MCP·GUI 명령 창의 스크립트는 파일을 못 읽고 못 씁니다. CLI만 스크립트가 있는 폴더 안의 상대 경로를 허용합니다. SQL의 `ATTACH`/`VACUUM INTO`/`PRAGMA`는 막습니다.
4. **멈추지 않는 계산은 없습니다.** 반복 횟수·행렬 크기·실행 시간에 상한을 둡니다.
5. **수식 함수는 결정적입니다.** 난수는 고정 시드, 데이터는 인수 범위로 받아 재계산 의존성이 추적됩니다.

## 4. 패키지별 범위

### 4.1 `db` — Access 방식

| 할 것 | 내용 |
|---|---|
| 파일 | `.accdb`/`.mdb` 가져오기(표, 열 형식, 기본 키, 관계, 저장 쿼리), SQLite 파일 가져오기·내보내기 |
| 쿼리 | SELECT 전체, 저장 쿼리, `:이름` 매개 변수 쿼리, `TRANSFORM … PIVOT` 크로스탭 |
| Access SQL 호환 | `TOP n`, `#날짜#`, `&` 문자열 연결, `LIKE '*'`, `Nz` `Left` `Mid` `UCase` `Format` 등 |
| 실행 쿼리 | INSERT/UPDATE/DELETE → 무결성 검사 후 초안, `SELECT … INTO` 새 표 |
| 정밀도 | `SUM`/`AVG`는 10진 정확 합산(0.1+0.2=0.3) |
| 폼·보고서 | 레코드 추가·수정·삭제 폼, 그룹 머리글·소계·총계 보고서 |
| 함수 | `DB.SQL(쿼리, 범위…)`, `DB.CROSSTAB(…)` |

**하지 않을 것:** `.accdb` 쓰기(Excel로 저장하면 Access가 가져올 수 있음), Access 폼·보고서 디자인과 VBA·매크로 실행, 여러 사용자 동시 쓰기.

### 4.2 `stata` — Stata 문법

| 분류 | 명령 |
|---|---|
| 데이터 | `use` `save` `describe` `list` `count` `generate` `replace` `egen` `drop` `keep` `rename` `sort` `gsort` `order` `label` `encode` `decode` `destring` `tostring` `recode` `collapse` `reshape` `merge` `append` `duplicates` `preserve` `restore` |
| 기술통계 | `summarize` `tabulate`(χ²) `tabstat` `correlate` `pwcorr` `ttest` `ci` |
| 추정 | `regress`(robust·cluster) `ivregress 2sls` `logit` `logistic` `probit` `poisson` `areg` `xtset`+`xtreg fe/re` `arima` `dfuller` |
| 추정 후 | `predict` `test` `lincom` `margins, dydx()` `estat vif/hettest/ic` `estimates store/table` |
| 문법 | `if`/`in`, `by`/`bysort`, `i.`·`c.`·`#`·`##`, `L.`·`D.`·`F.`, `local`/`global`, `foreach`/`forvalues`, `_n` `_N` `r()` `e()` `_b[]` |
| 그림 | `histogram` `scatter` `line` `graph bar` → 시트 차트 |
| 함수 | `STATA.RUN(범위, "명령")` |

**하지 않을 것:** Mata, ado 패키지 설치, 설문 가중치(`svy`), 그래프 세부 옵션. (지금 되는 명령은 [PACKAGES.md](PACKAGES.md) 3.5에 있습니다.)

### 4.3 `matlab` — MATLAB 문법

| 분류 | 내용 |
|---|---|
| 문법 | 행렬 `[ ]`, `:` 범위, 색인·`end`·논리 색인·삭제, 요소별 연산, `if/for/while/switch/try`, 사용자 `function`, 익명 함수, 셀 배열, 구조체 |
| 수학 | 선형대수(`\` `inv` `eig` `svd` `qr` `lu` `chol`), 통계, 다항식, 보간, 적분, `fzero` `fminsearch` `ode45`, `fft`, 복소수 |
| 문자열 | `sprintf` `fprintf` `num2str` `strsplit` `strjoin` `regexprep` 등 |
| 통합 문서 | `readmatrix`/`readcell`, `writematrix`/`writecell` |
| 그림 | `plot` `scatter` `bar` `histogram` `title` `xlabel` `legend` → 시트 차트 |
| 파일 | `.mat`(v5) 읽기·쓰기 |
| 함수 | `MATLAB.EVAL(코드, 인수…)` |

**하지 않을 것:** 툴박스, Simulink, 클래스 정의(`classdef`), MEX, 정수형 연산 규칙. (3차원 이상 배열은 나중에 넣었습니다. 지금 되는 것은 [PACKAGES.md](PACKAGES.md) 3.6에 있습니다.)

### 4.4 코어에 필요한 변경

- **분산형(XY) 차트**를 추가합니다(점, 점+선). `plot(x, y)`와 `scatter`에 필요합니다. 화면 그리기와 xlsx 내보내기를 함께 넣습니다.
- 변경 묶음 형식(`aegis-core::changes`)을 추가합니다.

## 5. 단계와 완료 기준

| 단계 | 내용 | 완료 기준 |
|---|---|---|
| 1 | 코어: 변경 묶음, 분산형 차트 | 기존 테스트 통과 |
| 2 | `matlab` 엔진 + 함수 | 문법·수치 테스트, 이상한 입력에도 패닉 없음 |
| 3 | `stata` 엔진 + 함수 + `.dta` | 회귀 결과를 손계산 가능한 값과 대조, `.dta` 왕복 |
| 4 | `db` SQLite·Access 가져오기·폼·보고서 | 기존 DB 테스트 유지, 파일 접근 차단 테스트 |
| 5 | CLI · MCP · GUI 명령 창 | MCP 쓰기는 초안만, `--smoke-test`·`--snapshot` 확인 |
| 6 | 문서 · 라이선스 고지 | `PACKAGES.md`, `AI_GUIDE.md`, `AGENTS.md`, `README.md` |

각 단계에서 `cargo fmt`, `clippy -D warnings`, `cargo test`를 통과시킵니다. 커밋·푸시·릴리스는 요청이 있을 때만 합니다.

## 6. 위험

| 위험 | 대응 |
|---|---|
| "호환"을 전부로 오해 | 지원하지 않는 명령·함수는 조용히 넘기지 않고 이름을 밝혀 오류를 냅니다 |
| 수치가 원 제품과 다름 | 표준 공식을 쓰고, 검산 가능한 테스트 값을 둡니다. 원 제품과의 대조는 하지 못합니다(라이선스 없음) |
| 낯선 파일 형식 파서의 패닉 | 가져오기를 패닉 격리(`catch_unwind`)와 크기 상한 안에서 실행 |
| 상표 | "Access", "Stata", "MATLAB"은 각 회사의 상표입니다. 화면에는 "…방식/문법"으로 표시합니다. 공개 배포 전 이름을 다시 확인하세요 |

## 7. 구현 결과 (2026-12-11)

위 범위를 구현했습니다.

**계획과 다른 점**

- AI(MCP)가 실행한 스크립트의 새 시트·차트·열 이름 변경은 초안에 담지 못해 보고만 합니다. 셀 변경만 초안이 됩니다.
- CSV·JSONL로 연 시트는 열 이름이 셀이 아니라 열 설정에 있습니다. Stata·MATLAB `readtable`은 그 이름을 쓰고, DB 표로 지정하면 제목 행을 새로 넣습니다.
- 명령 창은 시트 옆에 띄워 두는 창 하나에서 Stata·MATLAB·SQL을 바꿔 씁니다.

**확인한 것**: 테스트 263개, `clippy -D warnings`(Windows, Linux 대상 타입 검사), 서식 검사, 릴리스 빌드, 숨은 창 스모크 테스트, `.mdb` 가져오기와 분산형 차트 화면 이미지.

**아직 확인하지 못한 것**

- 실제 `.accdb` 파일(시험에는 Windows의 Jet 공급자로 만든 `.mdb`만 썼습니다).
- Stata·MATLAB 프로그램과의 결과 대조(손계산과 다른 방법으로만 확인).
- Linux에서의 SQLite C 빌드와 테스트(CI가 확인합니다).
- 명령 창을 화면에 띄운 상태의 키보드 조작(`Ctrl+Enter`, `F5`, `Esc`, `Tab`).
