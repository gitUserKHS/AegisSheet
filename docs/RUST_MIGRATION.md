# C++ → Rust 전환 계획 (AegisSheet 2)

AegisSheet 1.x(C++20, 약 5만 줄)를 단계별로 Rust로 다시 작성하면서 과학·수학·경제학용 STEM 계산 엔진을 더합니다.
각 단계가 끝날 때마다 테스트로 확인하고, 다음 단계는 확인 후 시작했습니다. R5에서 C++ 코드(`src/`, `CMakeLists.txt`, C++ 테스트·퍼저, 빌드 스크립트)를 지웠으므로 이제 저장소에는 Rust 코드만 있습니다.

## 의존성 원칙

- `aegis-core`, `aegis-stem`, `aegis-cli`: Rust 표준 라이브러리만 사용합니다(외부 크레이트 없음).
- `aegis-security`, `aegis-io`도 외부 크레이트 없이 작성했습니다. 암호화·키 유도·난수는 직접 구현하지 않고 운영체제 라이브러리를 부릅니다.
  Windows는 CNG(`bcrypt.dll`)를 직접 링크하고, Linux·macOS는 실행할 때 OpenSSL `libcrypto`를 `dlopen`으로 불러옵니다(빌드에 개발 패키지가 필요 없음).
- 운영체제 계층(R4의 Direct2D GUI): Microsoft의 `windows` 크레이트(0.58)만 씁니다. 이 크레이트가 빌드할 때만 쓰는 매크로 크레이트(`proc-macro2`, `quote`, `syn`, `unicode-ident`)가 함께 받아지지만 실행 파일에는 들어가지 않습니다. GUI 크레이트 밖에서는 여전히 외부 크레이트를 쓰지 않습니다.
- 최소 Rust 버전 1.80, 라이선스 MIT.

## 작업 공간 구조

| 크레이트 | 내용 |
|---|---|
| `crates/aegis-stem` | 수치 해석 엔진. 식 파서·컴파일러·기호 미분, ODE(Euler·Heun·RK4·Dormand–Prince RK45·암시적 사다리꼴), PDE(Crank–Nicolson 반응-확산, 파동), 선형대수(LU·QR·Cholesky·SVD·고유값·행렬 지수), Monte Carlo(xoshiro256**, 결정적 병렬), 금융공학, 최적화(Nelder–Mead·BFGS·차분 진화·GA·벌점 제약), 선형계획(2단계 심플렉스), 수치 미적분, 회귀·곡선 맞춤, 민감도(토네이도·Sobol), 트러스 FEM |
| `crates/aegis-core` | Decimal128(소수 9자리 정확 계산), SI·ISO 4217 단위, ISO 날짜, 엄격한 입력 해석, 엑셀 호환 수식 파서·평가기(동적 배열), 함수 약 385개, STEM 함수 62개, 통합 문서(의존성 순서 재계산·순환 검출·spill), 버전 관리(해시 체인 커밋·검토용 draft 브랜치·시나리오 브랜치·3-way 병합), SQL 엔진, tidy 변환, 데이터 프로파일, 수식 X-Ray(계보·순환 경로·평가 추적), WASM 샌드박스 |
| `crates/aegis-security` | AES-256-GCM 열 암호화와 키 저장소(PBKDF2-HMAC-SHA256, 키 확인값, 셀별 AAD), PII 탐지(주민·법인등록번호, 카드, 계좌, 전화, 이메일, API 키 등), 수식 주입·ZIP 폭탄·경로 조작·XML 엔티티 방어, 원자적 파일 쓰기, CP949→UTF-8, SHA-256 |
| `crates/aegis-io` | `.aegis` v2(JSON)·v3(ZIP) 읽기/쓰기, xlsx 가져오기/내보내기, CSV, JSONL, 감사 기록 내보내기, DEFLATE 압축·해제, ZIP, XML, JSON |
| `crates/aegis-mcp` | `aegis-mcp` 서버: JSON-RPC 2.0(MCP 2024-11-05), stdio(줄 단위·Content-Length)·named pipe·Unix 소켓, 게이트키퍼(권한 토큰, 변경 셀 수 상한, 프롬프트 주입 표시, 암호화 값 가림, 해시 체인 감사 기록), 사람의 승인·부분 승인 |
| `crates/aegis-gui` | `aegis-gui` 데스크톱 앱(Windows): Direct2D/DirectWrite 격자, 셀 편집기·수식 입력줄(IME), 실행 취소·다시 실행(편집마다 `User` 커밋), 서식·차트·필터·피벗, 데이터 도구, 열 암호화, AI 초안 검토, 라이브 MCP 파이프, SHA-256으로 검증하는 업데이트 확인 |
| `crates/aegis-cli` | `aegis` 명령: `eval`, `book`, `template stem`, `functions`, `open`, `convert`, `import-jsonl`, `encrypt`, `decrypt`, `pii`, `audit`, `validate-schema`, `optimize`, `bench`, `branch`, `diff`, `merge`, `sql`, `tidy`, `brief`, `xray`, `wasm` |

## 단계

| 단계 | 범위 | 상태 |
|---|---|---|
| **R1** | Rust 작업 공간, 코어(Decimal128·단위·날짜·값·수식·함수·통합 문서), STEM 엔진, STEM 시트 함수, 4시트 템플릿, CLI, CI | 완료 |
| **R2** | 파일 입출력과 보안: `.aegis` v3 읽기/쓰기, xlsx 가져오기/내보내기(DEFLATE 포함), CSV·JSONL, AES-256-GCM 열 암호화(CNG / Linux용 구현), 감사 로그, PII 탐지, 안전한 파일 쓰기 | 완료 |
| **R3** | MCP 서버(JSON-RPC 2.0, stdio·named pipe·Unix 소켓), 제안 검토·부분 승인, SQL 엔진, tidy, 과학 브리핑, WASM UDF 샌드박스, 버전 관리 | 완료 |
| **R4** | Direct2D/DirectWrite GUI(`windows` 크레이트), 자동 업데이트, 설치 프로그램 연결 | 완료 (R4a 기본 편집 앱, R4b 서식·차트·데이터 도구·설치 프로그램 전환) |
| **R5** | 남은 C++ 기능 이전(최적화·열 계약·정규식·환율·피벗·매크로·xlsx 조건부 서식/메모/차트/피벗/VBA, 데스크톱 앱 메뉴), C++ 소스·CMake·C++ CI 제거 | 완료 (2.0.0 릴리스는 별도) |

## R1에서 C++과 달라진 점

- 셀에 직접 입력한 `0.1` 같은 소수(소수점 아래 9자리 이하)는 수식 리터럴과 똑같이 Decimal128로 저장됩니다. 그래서 `=A1+A2=0.3`이 `TRUE`입니다. 지수 표기(`1e5`)는 C++과 같이 텍스트로 남습니다.
- 재계산은 매번 전체 수식을 의존성 순서로 한 번씩 평가합니다(증분 재계산은 R4에서 GUI와 함께 도입).
- `TODAY()`/`NOW()`는 UTC 기준입니다(호스트가 현지 시각을 줄 수 있음).

## R2 호환성 확인

C++ 1.3.4가 만든 파일과 서로 읽고 쓰는지 직접 확인했습니다.

- C++이 쓴 `.aegis`를 Rust로 읽고 v2·v3로 다시 쓰면, C++ `aegis_cli diff`에서 바뀐 셀이 0개입니다.
- Rust가 쓴 xlsx를 C++이 가져오면 수식 44개가 모두 살아 있고, Python openpyxl에서도 열립니다(한글 시트 이름, `_xlfn.` 함수, 계산값 포함).
- C++이 암호화한 열을 Rust가 올바른 암호로 풀고, 틀린 암호는 거부합니다. 반대로 Rust가 새 키로 암호화한 열도 C++이 풉니다.
- System·User·AI 커밋 6개와 암호화 열 변경이 담긴 C++ 파일에서, Rust의 감사 기록 JSON·CSV가 C++ 출력과 같고(CSV는 바이트까지 같음) 해시 체인 검증 결과도 같습니다.

## R2에서 C++과 달라진 점과 남은 일

- CSV 가져오기의 열 계약과 격리 시트는 R5에서 옮겼습니다(`aegis validate-schema`).
- xlsx: R4b부터 서식(글꼴·색·테두리·숫자 형식·정렬·줄 바꿈)·병합·행 높이·숨긴 행/열·링크·데이터 유효성·자동 필터를 읽고 씁니다. 조건부 서식·메모·차트·피벗·VBA·열 이름 머리글 행은 R5에서 더했습니다.
- `LET`/`LAMBDA` 매개변수(`_xlpm.`)는 접두어만 떼어 읽습니다.
- 잠긴 암호화 열을 CSV로 내보내면 `****`로 씁니다. 평문이 필요하면 `--include-decrypted`와 암호를 줍니다.

## R3 호환성 확인

C++ 1.3.4의 `aegis_cli`·`aegis_mcp_server`와 같은 파일로 결과를 비교했습니다.

- `diff`·`merge`(자동 병합, 충돌 목록과 종료 코드 2, `--strategy`)의 출력이 C++과 글자까지 같고, Rust가 병합한 파일과 C++이 병합한 파일을 C++ `diff`로 비교하면 바뀐 셀이 0개입니다.
- Rust가 만든 시나리오 브랜치를 C++이 읽고 전환하며, 그 반대도 됩니다.
- MCP 도구 `get_schema`·`get_scientific_briefing`·`inspect_formula_lineage`·`query_sql`·`debug_formula`의 결과가 C++ 서버와 같습니다(경과 시간 제외). Rust 서버가 저장한 검토용 draft 브랜치를 C++ 서버가 읽어 같은 diff를 냅니다.
- named pipe: C++ `--connect-live`가 Rust 서버에, Rust `--connect-live`가 같은 파이프에 연결됩니다. 파이프는 현재 사용자만 접근할 수 있습니다(`D:P(A;;GA;;;<SID>)`, 원격 클라이언트 거부).

## R3에서 C++과 달라진 점

- `read_range`는 데이터가 있는 행까지만 돌려줍니다(C++은 요청한 행 수만큼 빈 행을 채움).
- 데이터 프로파일에서 숫자 열에 섞인 글자(예: tidy 시트의 머리글 행)를 C++은 0으로 세지만 Rust는 글자로 셉니다.
- SQL은 C++과 같은 문법을 받습니다. `SELECT` 목록의 계산식(`Qty*Price`)은 두 버전 모두 아직 지원하지 않습니다.
- CSV를 가져올 때 한 열에 글자와 숫자가 섞이면 열 전체가 글자가 되므로, 보고서 형태의 CSV에는 tidy 합계가 0으로 나옵니다(C++과 같음). xlsx나 `.aegis`의 보고서는 정상입니다.

## R4a: 데스크톱 앱

`aegis-gui`는 C++ 앱의 화면 구성(수식 입력줄, 열·행 머리글, 시트 탭, 상태 표시줄, 밝은/어두운 색)을 따릅니다.

- 셀 편집기와 수식 입력줄은 Windows 기본 입력 상자라서 한글 IME 조합이 그대로 동작합니다. 편집하지 않을 때도 편집기가 키보드 포커스를 갖고 있다가, 글자를 치거나 IME 조합이 시작되면 바로 셀 편집으로 바뀝니다.
- 편집·붙여넣기·지우기·실행 취소는 한 번에 하나의 `User` 커밋으로 기록됩니다(해시 체인 유지, 암호화 열 값은 기록에 남기지 않음). 잘못된 수식은 거부되고 편집 상태가 유지됩니다.
- 앱 안에서 복사한 범위를 붙여넣으면 수식이 유지되고, 다른 프로그램에는 탭으로 구분한 표시값이 갑니다. 값 하나를 붙여넣으면 선택 범위 전체에 들어갑니다.
- 업데이트 확인은 GitHub 릴리스만 믿고, SHA256SUMS.txt에 있는 해시가 맞을 때만 내려받은 파일을 보관하며 실행 직전에 다시 확인합니다.
- `aegis-gui --smoke-test`는 숨은 창에 STEM 템플릿을 그려 보고 종료 코드 0으로 끝납니다(CI에서 실행).

## R4b: 서식·차트·데이터 도구와 설치 프로그램

- 화면 문구는 C++ 앱처럼 한국어입니다. 실행 취소 기록의 작업 이름과 엔진 오류 메시지는 아직 영어입니다.
- 도구 모음: 글꼴·크기 상자, 굵게·기울임·밑줄, 글자색·채우기 색, 테두리 8종, 맞춤, 줄 바꿈, 병합, 숫자 형식(쉼표·%·통화·날짜·지수·텍스트·사용자 지정), 소수 자릿수, 정렬, 필터, 차트, SQL.
- 서식은 `.aegis`의 C++ 키(`styles`, `merges`, `row_heights`, `notes`, `links`, `cond_rules`, `validations`, `filter`, `charts` 등)로 저장됩니다. C++이 쓴 서식 있는 `.aegis`를 Rust가 다시 쓰면 C++ `diff`에서 바뀐 셀이 0개입니다.
- 채우기 핸들 끌기, Ctrl+D/R, 행·열 삽입/삭제, 시트 추가·이름 바꾸기·삭제·이동은 수식 참조를 옮기고 한 번에 실행 취소됩니다.
- 조건부 서식(보다 큼·작음·같음·텍스트 포함·수식, 데이터 막대, 2·3색 눈금), 데이터 유효성(목록은 셀 옆 단추와 Alt+↓), 메모(Shift+F2), 링크(Ctrl+K, Ctrl+클릭으로 열기, https·mailto만 허용).
- 필터는 제목 칸의 ▾ 메뉴로 값 또는 조건(`>=100`, `*역*`)을 고릅니다. 피벗은 R5부터 새로 고칠 수 있는 라이브 피벗입니다.
- 차트 7종(세로·가로·누적 막대, 꺾은선, 원형, 도넛, 영역): 끌어서 옮기고 모서리로 크기를 바꾸며, 오른쪽 클릭으로 종류·제목·범례·눈금선·레이블·행/열 전환을 바꿉니다.
- 찾기(Ctrl+F, F3, Shift+F3)·바꾸기(Ctrl+H), 이름 정의와 이름 관리자, 시나리오 만들기·전환·병합, 3방향 파일 병합(충돌 시 내 값/가져온 값 선택), AI 초안 검토(승인·거절), SQL 결과 창과 새 시트, tidy, 데이터 프로필, 수식 X-Ray.
- 자동 저장과 복구: 저장하지 않은 문서를 5분마다 `%LOCALAPPDATA%\AegisSheet\recovery`에 복사하고(C++과 같은 파일 이름), 비정상 종료 뒤 다음 실행 때 복구를 묻습니다. 설정(`settings.txt`: 테마·자동 업데이트·확대 비율)과 최근 파일 10개(`recent.txt`)도 C++과 같은 파일을 씁니다.
- 실행 파일에 아이콘·버전 정보·매니페스트(공용 컨트롤 v6, PerMonitorV2, 긴 경로)를 넣습니다. `build.rs`가 `.res`를 직접 만들어 MSVC 링커에 넘기므로 리소스 컴파일러나 다른 크레이트가 필요 없습니다.
- 릴리스 실행 파일은 C 런타임을 정적으로 넣어(`.cargo/config.toml`의 `crt-static`) Visual C++ 재배포 패키지 없이 실행됩니다.
- 설치 프로그램과 릴리스 작업은 Rust 실행 파일을 1.x 이름(`aegis_gui.exe`, `aegis_cli.exe`, `aegis_mcp_server.exe`)으로 포장합니다. 그래서 이미 설치한 1.x의 바로 가기·파일 연결·자동 업데이트가 그대로 2.0으로 넘어옵니다.
- `aegis-gui --snapshot 그림.png`는 스모크 테스트 화면을 창 없이 PNG로 그립니다(화면 확인용).

## R5: 남은 기능 이전과 C++ 코드 제거

R4b까지 C++에만 있던 기능을 옮기고 C++ 코드를 지웠습니다.

- **코어**: 시트 최적화(`optimize`, 값이 모두 같을 때만 적용), 열 데이터 계약(빈 값·중복·정규식·최소/최대)과 `_Quarantine_<시트>` 격리, 역추적 없는 정규식, 환율표와 `CONVERT_FX`·통화 산술, 라이브 피벗 테이블(새로 고침), 입력 매크로(기록·재생), 채우기 방식(자동·계열·복사·서식만·서식 없이).
- **xlsx**: 조건부 서식(비교·텍스트·빈 셀·수식, 데이터 막대, 색조), 메모(VML 포함), 차트, 피벗 테이블(정의·캐시·레코드), `.xlsm` VBA 프로젝트와 코드 이름 보존, 열 이름 머리글 행(`_AegisSchemaHeader`)을 읽고 씁니다. VBA가 있는 문서를 `.xlsx`로 저장하면 거부합니다. C++ 1.3.4와 서로 만든 파일을 읽어 차트·조건부 서식·피벗·열 이름이 그대로 돌아오는 것을 확인했습니다.
- **CLI**: `validate-schema`(종료 코드 0/2/1), `optimize`(Dry-Run, 값이 달라지면 종료 코드 2), `import-jsonl`(SQL 뷰 연결), `bench`(200만 행), `convert --fail-on-formula-loss`, `.xlsm` 저장.
- **데스크톱 앱**: 선택하여 붙여넣기(값·수식·서식·행/열 바꿈, `Ctrl+Shift+V`), 채우기 방식, 시트 복제, 첫 행/열 고정, 행 높이 자동 맞춤, 글꼴 크게/작게(`Ctrl+Shift+>`/`<`), 라이브 피벗 테이블과 새로 고침, SQL 시트 새로 고침, 열 이름 바꾸기, 열 형식·단위·계약 설정, 계약 검사와 격리, 환율표, 최적화 진단·적용, 입력 매크로, 열 암호화·해제, 모든 키 잠그기, PII 검사, 감사 로그 내보내기, WASM 모듈 불러오기, 시트 가져오기, 예제 통합 문서와 200만 행 시트, AI 초안 부분 승인(체크 목록), `F4` 참조 고정 전환, 방향키·클릭·끌기로 수식 참조 고르기, 함수 목록과 단축키 도움말.
- **라이브 MCP 파이프**: **검토 → AI 에이전트 연결**이 `AegisSheet_Live_<pid>` 파이프를 엽니다. 요청마다 창의 현재 통합 문서를 넘겨받고(`McpServer::set_sync_in`), 에이전트의 draft는 창으로 돌아와 한 번에 되돌릴 수 있는 단계가 됩니다. `aegis-mcp --connect-live <pid>`로 연결하며, `--smoke-test`가 다른 스레드의 에이전트로 이 경로를 확인합니다.
- **지운 것**: `src/`(C++ 코어·보안·MCP·GUI·CLI), `CMakeLists.txt`, `tests/test_main.cpp`·`tests/fuzz`, C++ 앱을 키 입력으로 조작하던 Python GUI 테스트, `scripts/build.ps1`, CI의 MSVC·ASan·GCC 작업. C++ 퍼저는 `crates/aegis-io/tests/fuzz.rs`가 대신합니다: JSON·JSONL·CSV·SQL·수식·셀 입력·정규식·환율표·xlsx(ZIP과 안의 XML 부분 하나하나)·`.aegis`·DEFLATE·XML을 고정 시드로 변이시켜 패닉이 없는지 확인합니다(`AEGIS_FUZZ_ITERATIONS`로 횟수 조절, CI는 2,000회). 이 퍼저가 수식 파서·STEM 식 파서의 UTF-8 경계 패닉, 인수가 모자란 함수 약 100개(`=TEXT(1)` 등)의 패닉, 빈 환율표 줄의 패닉을 찾아 고쳤고, `crates/aegis-core/tests/arity.rs`가 모든 함수를 여러 인수 개수로 불러 봅니다.

### 1.x 화면 기능 (R6)

1.x C++ 앱의 화면에만 있던 기능도 2.0 데스크톱 앱(`crates/aegis-gui`)에 옮겼습니다. 이제 1.x에만 있는 기능은 없습니다.

- **검사기 패널** (`win/inspect.rs`, **보기 → 검사기 패널**, `Ctrl+Shift+I`): 수식 그래프와 계산 단계(`inspect_dag`, `debug_formula`; 그래프의 선행·후행 셀을 누르면 시트에서 강조·화살표와 함께 값·수식·주변 5×5 셀 미리 보기, 두 번 누르거나 **이 셀로 이동**으로 다른 시트의 셀까지 이동), 셀 변경 기록과 고른 시점으로 되돌리기(`rollback_cell`), AI 제안 영향 미리 보기와 승인·거절(`diff_branch`), SQL 미리 보기와 결과를 시트로, 감사 로그 체인 검증과 MCP 파이프 상태. 패널은 경계를 끌어 너비를 바꾸며, 열림·너비는 1.x와 같은 `inspector=`, `inspector_ratio=` 줄로 `settings.txt`에 남습니다.
- **KPI 바·통계 프로파일 모드·스마트 아웃라인** (`aegis-core/src/outline.rs`): KPI 바는 선택 범위(셀 하나면 그 열)의 행 수·합계·중앙값·숫자·결측·이상치를 숨긴 행을 빼고 셉니다. 프로파일 모드는 열 머리글에 결측 막대와 16칸 분포를, 셀에 이상치(`profile_column`의 기준) 빨간 표시를 그립니다. 스마트 아웃라인은 현재 열에서 같은 값이 이어지는 행을 묶고, 접힌 그룹은 건수·합계·평균 요약 줄로 보입니다. 편집 뒤에도 같은 자리의 그룹은 접힌 채로 다시 묶입니다. 암호화된 열은 통계를 숨깁니다.
- **수식 X-Ray 화살표·병목 셀** (`formula_lineage`, `slowest_formulas`): 선행은 파랑, 후행은 초록, 순환은 빨강 화살표이고, 범위 참조는 점선 상자, 재계산이 가장 느린 5% 셀은 빨간 칸입니다.
- **수식 입력** (`win/assist.rs`): 함수 이름 자동 완성(스프레드시트 함수와 STEM 함수), 인수 안내(`win/signatures.rs`의 1.x 안내 145개, 없으면 STEM 카탈로그), 셀 클릭·끌기로 참조 넣기, `Alt+Enter` 줄 나누기(셀 편집기와 수식 입력줄).
- **서식 복사 붓**(도구 모음, **서식 → 서식 복사**)과 **테두리 색**(**서식 → 테두리 색...**, 테두리 메뉴). 테두리 색은 선택 범위의 기존 테두리에도 적용됩니다.
- **가져오기**: CSV를 열거나 가져올 때 시트 이름·머리글 행·형식 자동 감지·열 형식을 고르는 창(`win/form.rs`)과 미리 보기, CSV·Excel 직후 PII 배너(첫 열 암호화, 검사 보고서, 닫기).
- **키 암호 변경**(**데이터 → 보안 → 현재 열의 키와 암호 바꾸기**): 새 키로 다시 암호화하고, 실패하면 이전 키로 되돌려 평문이 남지 않게 합니다.
- **▾ 옵션 단추**: 앱 안에서 복사한 것을 붙여넣거나 채우기 핸들을 끈 뒤 범위 옆에 나타나며, 한 번에 되돌린 뒤 고른 방식으로 다시 붙이거나 채웁니다.
- **AI 초안 셀 체크 목록**: 범위 입력 대신 바뀌는 셀을 체크 목록으로 고릅니다(모두 고르면 전체 승인, 고르지 않은 셀은 선택적으로 거절).
- **VBA를 Excel 사본으로 열기**(**데이터 → Excel에서 VBA 매크로 편집·실행 (복사본)**): `.xlsm` 사본을 저장해 Excel로 엽니다.

`--smoke-test`와 `--snapshot`이 숨은 창에서 검사기의 모든 탭, KPI 바, 프로파일, 아웃라인, X-Ray, PII 배너, 서식 복사, ▾ 단추, 자동 완성과 셀 클릭 참조를 그려 봅니다. 대화 상자(CSV 옵션, 키 변경, 체크 목록)는 창을 띄워야 하므로 자동 확인에서 빠집니다.

### 2.0.2: 뒤로/앞으로와 차트 편집

- 웹 브라우저처럼 뒤로/앞으로 이동합니다(`Alt+←`/`Alt+→`, 툴바, 마우스 뒤로·앞으로 단추, 보기 메뉴). 다른 시트로 옮기거나 40행·15열 이상 뛴 곳이 기록되고, 방향키로 조금 움직이면 그 자리의 위치만 바뀝니다. 이름이 바뀐 시트는 따라가고 지워진 시트는 건너뜁니다(`crates/aegis-gui/src/nav.rs`).
- 차트 편집 창(차트 두 번 클릭 또는 오른쪽 클릭 → 차트 편집): 제목, 종류, 데이터 범위, 계열 이름, 크기, 범례·눈금선·레이블·행/열 전환을 한 번에 고치고 한 단계로 되돌립니다.

### 2.1.0: 기능 패키지

- 함수와 메뉴를 패키지로 나누고 기능 프로필(기본·연구·사무·전체)로 화면에 보일 것을 고릅니다. 숨긴 패키지의 수식도 계산됩니다.
- 계량경제(`ECON.*`), BI 대시보드(`BI.*`), Access 방식 데이터베이스(`.accdb/.mdb`·SQLite 가져오기, SQL, 폼·보고서), Stata 문법 통계, MATLAB 문법 스크립트를 기본 패키지로 넣었습니다. 자세한 내용은 [PACKAGES.md](PACKAGES.md).
- 서명된 외부 패키지(WASM·외부 프로세스)를 설치할 수 있습니다.
- 빌드에는 Rust 1.87 이상과 C 컴파일러(SQLite)가 필요합니다. 설치한 프로그램에는 추가 설치가 필요 없습니다.

### 2.3: 화면 개편

- **리본과 명령 검색** (`win/ribbon.rs`, `win/pop.rs`): 메뉴 막대와 도구 모음을 탭 7개의 리본으로 바꿨습니다. 메뉴 정의(`win/menus.rs`)는 그대로 하나이고, 리본의 **…**, `Alt+글자`, 명령 검색이 모두 이 정의를 씁니다. 그래서 기능 프로필이 숨긴 명령은 어디에서도 보이지 않습니다.
- **창 안에 그리는 목록** (`win/pop.rs`): 명령·함수·이름·시트·글꼴·크기·색·필터 값 목록은 대화 상자 대신 시트 위에 뜹니다. 필터는 값을 여러 개 고를 수 있습니다.
- **수식 입력줄·스크롤 막대·시트 탭·상태 표시줄** (`win/frame.rs`): 모두 Direct2D로 그립니다. 네이티브 입력 상자는 글자를 치는 동안에만 그 자리에 나타나므로 한글 조합은 그대로 됩니다.
- **찾기 줄** (`win/findbar.rs`), **처음 화면** (`win/start.rs`), **테마** (`win/theme.rs`: 밝은/어두운 색, 대화 상자·팝업 메뉴·제목 표시줄까지 적용).
- **셀 표시**: 긴 글자는 오른쪽 빈 셀 위로 이어지고, 칸에 들어가지 않는 숫자는 `###`으로 보입니다(잘린 숫자를 다른 값으로 읽지 않도록).
- **함수 설명**: 모든 함수에 한국어 한 줄 설명(`src/about.rs`)이 있어 함수 찾기와 자동 완성에 나옵니다. 함수를 추가하면 여기에도 한 줄을 넣어야 테스트가 통과합니다.
- **CSV 시트의 첫 데이터 행**: 제목이 열 이름으로 들어간 시트에서 첫 데이터 행을 제목으로 보던 문제를 고쳤습니다. 규칙은 하나(`Sheet::names_are_titles`, 범위는 `titled_by_names`)이고 필터(▾는 열 머리글에 나옵니다), 정렬, 피벗, 차트, 스마트 아웃라인, BI 슬라이서, 데이터 계약 검사, 보고서 정리, 개인정보 검사, DB 보고서와 `DB.*`·`STATA.RUN`이 함께 씁니다. Stata의 `use 시트!A1:C9`와 MATLAB의 `readtable` 범위도 같습니다. 이전 버전에서 저장한 필터와 피벗은 열 때 자동으로 맞춥니다. 피벗의 숫자는 여는 것만으로 바뀌지 않으며, 새로 고치라는 안내가 나옵니다.
- **피벗이 읽는 행**: 원본의 데이터 행을 모두 지우면 피벗 정의가 조용히 사라지던 문제를 막았습니다. 이제 마지막 데이터 행은 피벗이 있는 동안 지울 수 없다고 알립니다.
- **큰 표**: 셀 하나만 고르고 정렬·필터·피벗을 하면 1만 행까지만 표로 보던 문제를 고쳤습니다. 화면을 그릴 때 시트 전체를 훑지 않아 100만 셀 시트도 한 번 그리는 데 약 4ms입니다.
- `--snapshot`에 `--tab=N`, `--fold`, `--select=A1:C5`, `--show=palette|functions|names|sheets|fonts|sizes|fill|font-color|filter|find|replace|start|edit|bar|tip`, `--type=글자`를 더해 창 없이도 각 부분을 그림으로 확인합니다.

### 2.4: 회계 실무 시험에서 나온 문제와 빠져 있던 기능

- **Access**: 필수·기본값 속성, `[SELECT …].` 하위 쿼리, 초안을 승인하는 `aegis draft` 명령, 명령줄에서 한 가져오기·쓰기·스크립트의 감사 기록.
- **Stata**: `import delimited` 옵션, 날짜 함수와 서식, `hausman` `newey` `levelsof` `esttab` `margins 변수` 등. **CSV의 날짜는 이제 글자로 읽습니다**(Stata와 같음).
- **MATLAB**: 문자열 배열, `datetime`, 표, `regress` `linprog` `quadprog` 등. **큰따옴표 글자는 이제 문자열 배열**이라 `length("abc")`는 1입니다.
- **Excel**: 채권·감가상각·데이터베이스·바이트 함수, `[DBNum]` 서식, 숨긴 시트·보호·인쇄 설정 보존. Excel에 없는 함수가 든 파일을 Excel에서 열면 바로 `#NAME?`이 되던 문제를 고쳤습니다. **`NOW()`·`TODAY()`는 현지 시각**입니다(전에는 UTC).
- **Excel(피벗·아이콘)**: `GETPIVOTDATA`, 필드가 여러 개인 피벗(만들기·새로 고침·Excel과 주고받기, 명령줄 `aegis pivot`), 아이콘 집합 20종, 차트의 축 제목과 계열별 선·표식.
- **Stata(언어)**: `matrix`, `program define`과 `syntax`, `bootstrap`·`simulate`·`permute`·`jackknife`·`statsby`, `qreg` `tobit` `nbreg` `glm` `mixed` `sureg` `prais` `rreg` `pca` `stepwise` `outreg2`, 겹쳐 그리는 그래프. 결과는 scipy로 따로 계산한 값과 맞춰 봤습니다.
- **MATLAB(자료형)**: `containers.Map`, 구조체 배열, 3차원 이상 배열, 표 색인과 결합. 3차원 연산 966건을 numpy 계산값과 맞춰 봤습니다. **셀 안의 셀은 이제 한 칸**이라 `{1, {2,3}}`의 크기는 2입니다(전에는 3). 표의 `class`는 `table`입니다(전에는 `struct`). `plot`은 표식 없는 선을 그립니다.
- **CSV**: 소수 10자리 이상이거나 지수가 있는 숫자 열이 글자로 들어오던 문제를 고쳤습니다.
- **최적화**: 느려지는 XLOOKUP 묶기는 하지 않고, 키 목록 XLOOKUP은 색인을 만들어 찾습니다.

### 2.4.1: 2.4.0 실무 시험에서 나온 문제

- **`5%`는 0.05입니다.** 전에는 값 5에 단위 `%`를 붙여 `=A1*B1`이 100배로 나왔습니다. 백분율 서식의 셀은 0.05로 계산하고 `5%`로 보입니다.
- **정리(`tidy`)**: 제목이 두 줄인 표에서 같은 이름이 되는 열을 조용히 버리던 문제를 고쳤습니다. 표에 넣지 못한 열이 있으면 이름을 알립니다.
- **`aegis sql`·`query_sql`·`brief`**: 제목 행을 자료로 세지 않습니다. 열끼리 계산(`SUM(qty*unit_price)`)을 할 수 있습니다.
- **Access**: 큰따옴표 글자, 예 = −1, 자동 번호, 도메인 함수, `ALL`/`ANY`, `Partition`, 시각 상수. 조회 60개의 답을 실제 Access 엔진과 맞춰 봤습니다.
- **Stata**: `arima`가 조건부 추정 대신 전체 최대우도로 추정합니다. **계수와 관측치 수가 전과 다릅니다.** `ECON.ARIMA`는 전처럼 조건부 제곱합(CSS)입니다.
- **Excel**: 날짜·시각 글자의 계산(`="17:30"-"09:00"`), 기간이 소수인 `VDB`, `DATEDIF(…,"yd")`, `ROUNDUP`, 월말의 `ACCRINT`·`AMORDEGRC`·`AMORLINC`, 1E40을 넘는 곱. `TEXT("1234","#,##0")`처럼 숫자로 읽히는 글자는 숫자로 서식을 입힙니다.
- **감사 기록**: 초안을 거절하면 누가 왜 거절했는지 남습니다.
- **시나리오**: 브랜치를 바꾸고 저장할 때 셀 병합이 사라지던 문제를 고쳤습니다.
- **차트**: 표식 없는 꺾은선 차트를 그대로 유지합니다.

### 2.4.1 실무 시험에서 나온 문제

- **Access 예/아니요**: `INSERT`에서 빠뜨리거나 Null을 넣은 예/아니요 필드는 빈칸이 아니라 `FALSE`가 됩니다(실제 Access와 같음). 전에 빈칸으로 들어간 셀은 바꾸지 않으니 `UPDATE 표 SET 재직=False WHERE 재직 IS NULL`로 채우세요.
- **암호화 열의 계산**: `db query`와 도메인 함수가 암호화 열의 합계를 0으로 내놓지 않고 거절합니다. 열을 그대로 고르기와 `COUNT(열)`은 됩니다.
- **Stata의 빠진 시점**: `arima`·`dfuller`는 빠진 달의 앞뒤를 붙이지 않고 시간 간격대로 셉니다. **빠진 달이 있는 자료는 계수가 전과 다릅니다.** `newey`는 전부터 시간 간격대로 셌고, 이제 셋 다 빈 곳이 있으면 알립니다. `tsset`의 `delta()`가 실제로 쓰입니다.
- **xlsx의 환율표**: 환율표를 xlsx에 함께 저장합니다. 환율표 없이 저장된 예전 파일은 `CONVERT_FX`의 저장된 결과로 환율을 되살리고 그 사실을 알립니다.
- **숫자 연도 제목**: `구분 | 2024 | 2025`를 제목 행으로 알아봅니다(`SELECT 구분, [2024]`). 확실한 제목 행은 열 글자로 물어도(`SELECT A, COUNT(*)`) 자료로 세지 않습니다.
- **`aegis sql`**: `ROUND`·`ABS`·`COALESCE`를 집계와 함께 쓸 수 있습니다(`ROUND(AVG(x),2)`).
- **글자로 된 날짜와 수**: `"26-1-31"`, `"1/2"`, `"1 1/2"`, 전각 `"５"`를 Excel처럼 계산합니다. `"2026.1.31"`은 계산에서는 Excel처럼 `#VALUE!`이고, `YEAR`·`DATEVALUE`처럼 날짜를 받는 함수는 계속 읽습니다. `13/1`을 13으로, `2026/1`을 2026으로 읽던 문제도 고쳤습니다.
- **정리(`tidy`)**: 연도 제목(`2024년`, `2024`)을 세로로 풀고, 기간 뒤의 `누계`·`평균` 열은 행마다 되풀이하지 않습니다.

## 빌드와 테스트

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run --release -p aegis-cli -- template stem
cargo run --release -p aegis-cli -- convert data.xlsx data.aegis
$env:AEGIS_PASSPHRASE = '...'; cargo run --release -p aegis-cli -- encrypt data.aegis --sheet Sheet1 --col B --key hr
cargo run --release -p aegis-cli -- merge base.aegis ours.aegis theirs.aegis --output merged.aegis
cargo run --release -p aegis-mcp -- --file data.aegis            # MCP 서버(stdio)
cargo run --release -p aegis-mcp -- --demo --pipe AegisSheet_Live # named pipe / Unix 소켓
cargo run --release -p aegis-gui -- data.aegis                    # 데스크톱 앱(Windows)
cargo run --release -p aegis-gui -- --snapshot shot.png           # 창 없이 화면을 PNG로
```

암호는 명령줄 인자로 받지 않습니다. 환경 변수 `AEGIS_PASSPHRASE`(또는 `--pass-env 이름`)로 넘깁니다.

GitHub Actions의 `rust` 작업이 Windows와 Ubuntu에서 서식 검사·clippy·테스트·CLI 확인, 파일 변환·암호화 확인, 열 계약·최적화 확인, 병합·SQL·MCP 확인을, Windows에서 GUI 스모크 테스트(라이브 MCP 파이프 포함)를 실행합니다.
