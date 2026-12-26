# AegisSheet

**AegisSheet**는 엑셀처럼 쓰면서도 엑셀이 못 하는 것(정확한 계산, 단위 검사, 열 단위 암호화, 변경 기록, AI 제안 검토, 과학·공학·경제 계산)을 더한 Windows 데스크톱 스프레드시트입니다.
2.0부터 전부 Rust로 작성했습니다. 계산 엔진·파일 입출력·보안은 Rust 표준 라이브러리만 쓰고, 데스크톱 앱(Direct2D/DirectWrite)은 Microsoft의 `windows` 크레이트를 씁니다. 데이터베이스·통계·행렬 패키지는 SQLite 등 공개 라이브러리를 씁니다([THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)). 암호화는 운영체제 라이브러리(Windows CNG, Linux·macOS의 OpenSSL libcrypto)를 씁니다. Linux·macOS에서는 데스크톱 앱 없이 명령줄 도구와 MCP 서버를 씁니다.

---

## 다운로드 및 설치 (Windows)

개발 도구 없이 바로 내려받아 쓸 수 있습니다. **[최신 릴리스 페이지(Releases)](https://github.com/gitUserKHS/AegisSheet/releases/latest)**에서 원하는 방식을 선택하세요.

| 방식 | 파일 | 특징 |
|---|---|---|
| **설치 프로그램 (추천)** | `AegisSheet-vX.Y.Z-win-x64-setup.exe` | 다음 → 설치만으로 완료. 관리자 권한 없이도 설치 가능, 시작 메뉴·바탕화면 바로가기 생성, `.aegis` 파일 더블클릭 연결, Windows 설정에서 깔끔하게 제거 |
| **무설치 포터블** | `AegisSheet-vX.Y.Z-win-x64-portable.zip` | 압축 해제 후 `aegis_gui.exe`(또는 `AegisSheet.bat`) 바로 실행. USB나 원하는 폴더에서 그대로 사용 |

- **외부 런타임 불필요**: C 런타임을 실행 파일에 정적으로 넣어 Windows 10/11(64비트)에서 별도 설치 없이 바로 실행됩니다.
- **자동 업데이트**: 프로그램 시작 시 GitHub Releases에서 새 버전을 자동으로 확인하고, 최신 설치 파일(또는 포터블 ZIP)과 `SHA256SUMS.txt`를 HTTPS로 받아 무결성을 검증한 뒤 상단 배너로 바로 설치할 수 있게 안내합니다(**도움말 → 업데이트 확인 / 시작할 때 업데이트 확인**).
- **Windows SmartScreen 안내**: 개인 오픈소스 배포판으로 유료 코드 서명이 되어 있지 않아 최초 실행 시 "Windows의 PC 보호" 화면이 나타날 수 있습니다. **추가 정보 → 실행**을 누르면 정상 실행되며, 배포 페이지의 `SHA256SUMS.txt`로 파일 무결성을 확인할 수 있습니다.

## 빠른 시작

1. 설치 버전은 시작 메뉴의 **AegisSheet**를 실행하고, 포터블 버전은 압축을 푼 폴더에서 `aegis_gui.exe`를 실행합니다. `.aegis`, `.xlsx`, `.xlsm`, `.csv`, `.jsonl` 파일을 창으로 끌어다 놓거나 인자로 넘겨 바로 열 수도 있습니다.
2. 처음 화면에서 **기능 데모**를 누르면 차트·조건부 서식·단위(kg)·통화(KRW)를, **STEM 모델**을 누르면 미분방정식 모형(로트카-볼테라)을 볼 수 있습니다. 최근 문서도 여기에 나옵니다. 처음 화면이 필요 없으면 아래쪽 **시작할 때 이 화면 보이기**를 끄고, 다시 보려면 **보기 → 시작 화면**을 누르세요.
3. 무엇이 어디 있는지 모르겠으면 `Ctrl+Shift+P`(또는 `Alt+Q`)를 누르고 하고 싶은 일을 적으세요. 단축키 전체는 **파일 → 도움말 → 바로 가기 키**에 있습니다.

### 엑셀처럼 쓰기

맨 위 줄에는 저장·실행 취소·다시 실행, **파일** 메뉴, 리본 탭(**홈·삽입·수식·데이터·검토·보기·도구**), 명령 검색이 있습니다. 탭을 누르면 자주 쓰는 명령이 단추로 나오고, 단추에 마우스를 올려 두면 설명과 단축키가 나옵니다. 탭 오른쪽 끝의 **…**에는 그 탭의 모든 명령이 메뉴로 들어 있습니다(편집·서식 메뉴는 **홈** 탭). 아래 표의 **편집 → 채우기** 같은 경로는 이 메뉴의 위치이고, `Alt+E`(편집)·`Alt+O`(서식)처럼 `Alt`와 글자로도 열립니다. 화면을 넓게 쓰려면 `Ctrl+F1`로 리본을 접으세요.

**명령 검색**(`Ctrl+Shift+P`)은 명령·함수·시트·이름·최근 문서를 한곳에서 찾습니다. 초성(`ㅈㄹ` → 정렬)으로도 찾고, `B120`처럼 셀 주소를 적으면 그 셀로 갑니다.

아래쪽 **☰**는 현재 문서의 모든 시트를 보여 주고, 시트 탭은 끌어서 순서를 바꿉니다. 오른쪽 아래의 **−**와 **＋**로 확대율을 조절하고, 가운데 백분율을 누르면 100%로 돌아갑니다. 셀을 여러 개 고르면 상태 표시줄에 평균·개수·합계·최소·최대가 나오며, 누르면 값을 복사할 수 있습니다. 어두운 테마(**보기 → 어두운 테마**)는 메뉴와 대화 상자까지 적용됩니다.

긴 상태 메시지는 **자세히**를 눌러 전체 내용을 읽을 수 있습니다. **검사기 → 수식 그래프**를 열면 수식 X-Ray 요약이 검사기에 표시됩니다. 그래프가 보이지 않을 때는 상태 표시줄의 **X-Ray**를 누르세요. 설정 창에서 아래쪽 입력란이나 확인 버튼이 보이지 않으면 마우스 휠로 스크롤하거나 `Tab`으로 다음 항목으로 이동할 수 있습니다.

**여러 시트가 있는 문서에서 CSV를 선택하면 현재 시트만 내보냅니다.** 이때 원래 문서의 저장 경로와 미저장 표시가 유지됩니다. 모든 시트를 보존하려면 `.aegis` 또는 Excel 형식으로 따로 저장하세요. JSONL·NDJSON 파일을 열고 `Ctrl+S`를 누르면 저장할 형식을 고를 수 있습니다.

| 하고 싶은 일 | 방법 |
|---|---|
| 엑셀 파일 열기·저장 | `Ctrl+O`로 `.xlsx`/`.xlsm`을 열거나 창으로 끌어다 놓습니다. **다른 이름으로 저장**에서 `.xlsx`, `.xlsm`(VBA 보존), `.csv`(현재 시트)를 고릅니다. 기록·브랜치·암호화는 `.aegis`에만 남습니다. |
| 다른 파일의 시트 추가 | **파일 → 시트 가져오기**: xlsx·csv·jsonl 파일의 시트를 현재 문서에 붙입니다(되돌리기 가능). CSV에서 모든 값이 `1,000`, `₩2,500` 같은 금액이거나 `2026/1/5` 같은 날짜인 열은 숫자와 날짜로 읽습니다. CSV는 시트 이름, 첫 행을 머리글로 쓸지, 형식 자동 감지, 열 형식(`1=Text, 3=Decimal128`)을 미리 보기와 함께 고릅니다. CSV·Excel을 열거나 가져오면 개인정보로 보이는 열을 위쪽 배너로 알리고 바로 암호화할 수 있습니다. |
| 복사·붙여넣기 | `Ctrl+C`/`Ctrl+V` — 다른 프로그램과는 탭 구분 형식으로 주고받고, 앱 안에서 복사한 수식은 상대 참조가 옮겨집니다. 값 하나는 선택 범위 전체에 들어갑니다. 붙여넣거나 채운 범위 옆 ▾ 단추로 값만·수식만·서식만·행/열 바꿈, 연속 데이터·셀 복사·서식만·서식 없이로 바꿀 수 있습니다. |
| 선택하여 붙여넣기 | **편집 → 선택하여 붙여넣기**: 값만(`Ctrl+Shift+V`), 수식만, 서식만, 행/열 바꿈. |
| 채우기 | `Ctrl+D` / `Ctrl+R`, 또는 선택 범위 오른쪽 아래 ■를 끕니다. ■를 두 번 클릭하면 옆 열의 데이터가 있는 행까지 채웁니다. 숫자들의 간격, 날짜·시각·요일·월·분기, 갑을병·자축인, 번호가 붙은 텍스트(`00101` → `00102`)를 이어 갑니다. **편집 → 채우기**에서 연속 데이터·셀 복사·서식만·서식 없이를 고릅니다. |
| 수식 입력 | 셀에서 입력하거나 `F2`, 또는 수식 입력줄을 누릅니다. 수식이 가리키는 범위는 수식과 시트에 같은 색으로 표시됩니다. **fx**(`Shift+F3`)는 함수 이름이나 설명(`평균`, `회귀`)으로 함수를 찾아 넣습니다. 함수 이름을 치면 후보 목록이 뜨고(`↑↓`로 고르고 `Tab`으로 넣기), 괄호 안에서는 인수 안내가 지금 인수를 굵게 보여 줍니다. `=`, `(`, `,`, 연산자 뒤에서 셀을 클릭하거나 끌면, 또는 방향키를 누르면 셀 참조가 들어가고 `Shift+방향키`로 범위가 됩니다. `F4`는 커서가 있는 참조의 고정(`A1` → `$A$1` → `A$1` → `$A1`)을 바꾸며 범위는 양끝이 함께 바뀝니다. `Alt+Enter`는 셀 안에서 줄을 나눕니다. |
| 자동 합계 | **Σ**(`Alt+=`): 위나 왼쪽의 숫자를 더하는 수식을 제안합니다. 그대로 `Enter`를 누르거나 다른 범위를 끌어 바꿉니다. 옆의 ▾에서 평균·개수·최대·최소를 고릅니다. 숫자 범위를 고르고 누르면 아래에 합계를 한꺼번에 넣습니다. |
| 날짜·시각 | `Ctrl+;`는 오늘 날짜를, `Ctrl+Shift+;`는 현재 시각을 넣습니다. |
| 숫자 입력 | `1,000`, `₩1,000`, `(1,000)`, `12:30`, `1 1/2`, `2026/1/5`처럼 입력하거나 다른 프로그램에서 붙여 넣은 값은 Excel처럼 숫자·시각·날짜로 읽고 표시 형식도 맞춥니다. `007` 같은 코드와 연도가 없는 `1-5`, `1/3`은 텍스트로 둡니다. 텍스트로 넣으려면 `'`를 앞에 붙이거나 표시 형식을 텍스트로 바꿉니다. |
| 탐색 | `Ctrl+방향키`로 데이터 끝, `Ctrl+PgUp/PgDn`으로 시트, `Ctrl+G` 또는 주소 칸으로 셀·범위·이름으로 이동, `Ctrl+휠`로 확대/축소. 웹 브라우저처럼 **뒤로/앞으로**(`Alt+←`/`Alt+→`, **보기** 탭의 ←/→ 단추, 마우스 뒤로·앞으로 단추, **보기 → 뒤로/앞으로**)로 앞서 보던 시트와 위치(다른 시트로 옮기거나 이동·링크·수식 그래프·`Ctrl+방향키`로 멀리 뛴 곳)를 오갑니다. |
| 행·열 | 머리글을 오른쪽 클릭해 삽입·삭제·숨기기를 선택합니다. `Shift+Space`는 행 전체를, `Ctrl+Space`는 열 전체를 고르고, `Ctrl+Shift++`와 `Ctrl+-`는 삽입과 삭제, `Ctrl+9`와 `Ctrl+0`은 행과 열 숨기기입니다. 경계를 끌면 크기를 조절하고, 두 번 클릭하면 너비나 높이를 자동으로 맞춥니다. **서식 → 행 높이 자동 맞춤**은 글꼴 크기와 셀 안의 줄바꿈을 반영합니다. |
| 틀 고정 | **보기 → 현재 셀에서 틀 고정 / 첫 행 고정 / 첫 열 고정**. |
| 셀 서식 | **홈** 탭의 글꼴·크기 상자(`Ctrl+Shift+>` / `<`로 한 단계씩), 굵게·기울임·밑줄(`Ctrl+B/I/U`), 글자색·채우기(색 단추는 마지막에 쓴 색을, 옆의 ▾는 색 목록을 엽니다), 테두리와 테두리 색, 맞춤, 줄 바꿈, 병합, 표시 형식(쉼표·%·통화·날짜·지수·텍스트·사용자 지정), 소수 자릿수. 붓(서식 복사)을 누르고 다른 셀을 고르면 서식만 옮겨집니다(`Esc` 취소). |
| 조건부 서식 | **서식 → 조건부 서식**: 보다 큼·작음·같음·텍스트 포함(`*역*`)·수식 규칙, 데이터 막대, 2·3색 눈금. |
| 데이터 유효성 검사 | **데이터 → 데이터 유효성 검사**: 목록(`서울,부산,인천`, 셀 옆 ▾ 단추와 `Alt+↓`)이나 숫자 범위. Excel 파일로도 저장됩니다. |
| 정렬·필터 | **데이터 → 오름차순/내림차순 정렬**, **필터**(`Ctrl+Shift+L`): 제목 칸 ▾에서 보일 값을 여러 개 체크하거나(값이 많으면 위쪽 칸으로 찾습니다. 목록에는 서로 다른 값 1만 개까지 나옵니다) **조건으로 필터**에 `>=100`, `*역*` 같은 조건을 씁니다. CSV처럼 제목이 열 이름으로 들어간 시트는 ▾가 열 머리글(`A · 지역`)에 나오고 1행부터 걸러집니다(피벗 테이블과 차트도 1행부터 셉니다). `Alt+↓`로도 엽니다. |
| 찾기·바꾸기 | `Ctrl+F`를 누르면 수식 입력줄 아래에 찾기 줄이 열립니다. 적는 대로 찾은 셀이 노랗게 표시되고, `Enter`/`Shift+Enter`(또는 `F3`)로 다음·이전으로 갑니다. `Ctrl+H`는 바꿀 내용 칸을 함께 엽니다. `Esc`로 닫습니다. |
| 메모·링크 | `Shift+F2`로 메모, `Ctrl+K`로 링크(`https`·`mailto`만, `Ctrl+클릭`으로 열기). |
| 차트 | 데이터를 선택하고 **삽입 → 차트**: 세로·가로·누적 막대, 꺾은선, 원형, 도넛, 영역. 끌어서 옮기고 모서리로 크기를 바꾸며, 오른쪽 클릭으로 종류·제목·범례·눈금선·레이블·행/열 전환을 바꿉니다. 차트를 두 번 클릭하거나 오른쪽 클릭 → **차트 편집**을 고르면 제목·종류·데이터 범위·계열 이름·크기·표시 옵션을 한 창에서 고치고, `Ctrl+Z`로 한 번에 되돌립니다. 데이터 범위에 `매출!A1:E9`처럼 다른 시트를 쓸 수 있고, **그리지 않을 열**에 `C, D`를 적으면 떨어진 열만 골라 그립니다. |
| 피벗 테이블 | 머리글이 있는 표에서 **삽입 → 피벗 테이블...**에 `A B 합계`(그룹 열, 값 열, 합계/개수/평균)를 적습니다. 원본을 고친 뒤 **데이터 → 피벗 테이블 모두 새로 고침**. Excel 파일에도 피벗으로 저장됩니다. |
| 시트 | 탭의 `+`, 더블클릭으로 이름 바꾸기, 끌어서 순서 바꾸기, 오른쪽 클릭 메뉴, **삽입 → 시트 복제**. |
| 이름 | **수식 → 이름 정의 / 이름 관리자**: `=SUM(매출)*세율`, `=LAMBDA(…)`로 정의하면 함수처럼 부릅니다. |
| 열 형식·단위·계약 | **데이터 → 열 형식, 단위, 계약...**에 `형식=Decimal 단위=kg 필수 고유 최소=0 최대=100 정규식=^ORD-\d{6}$`처럼 적습니다. 계약을 어기는 입력은 거부되고, **데이터 계약 검사**는 기존 행을 검사하며 **계약 위반 행 격리**는 위반 행을 `_Quarantine_<시트>`로 옮깁니다. |
| 열 이름 | **데이터 → 열 이름 바꾸기**: `Sales[Revenue]` 같은 구조적 참조도 함께 바뀝니다. |
| 통화 환산 | **데이터 → 환율표...**에 `기준일 2026-01-31; 2026-01-31 USD KRW 1350.25`처럼 적습니다. `=CONVERT_FX(금액, "USD", "KRW", [날짜])`와 `KRW + USD` 계산이 이 표를 씁니다(없으면 `#UNIT!`). |
| SQL·정리·프로필 | **데이터 → SQL 쿼리**(결과를 새 시트로 묶어 두면 **SQL 시트 모두 새로 고침**), **보고서를 정돈된 표로 (Tidy)**, **데이터 프로필 (Brief)**. |
| 최적화 | **데이터 → 통합 문서 최적화 진단**은 사본에서 유령 서식·남는 범위·느린 수식을 정리해 보고, **최적화 적용**은 모든 값이 그대로일 때만 반영합니다. |
| 입력 매크로 | **데이터 → 입력 매크로 기록**은 선택한 셀의 값·수식을 저장하고, **입력 매크로 실행**은 활성 셀에서 상대 참조를 옮겨 다시 입력합니다(한 번에 되돌리기). |
| 순환 참조 반복 계산 | **수식 → 반복 계산 (순환 참조)**: 최대 횟수와 변화 한도를 적으면(예: `100, 0.001`) 평균 잔액 이자처럼 서로 물린 수식을 값이 멈출 때까지 계산합니다. 비우면 끕니다. 꺼져 있으면 `#CYCLE!`로 보입니다. |
| 수식 X-Ray | **수식 → 수식 X-Ray**: 선행·후행 셀, 순환 경로, 평가 과정. **보기 → 수식 X-Ray 화살표와 병목 셀**을 켜면 시트 위에 선행(파랑)·후행(초록)·순환(빨강) 화살표와 재계산이 가장 느린 5% 셀이 보입니다. |
| 검사기·통계 보기 | **보기 → 검사기 패널**(`Ctrl+Shift+I`): 오른쪽 패널에서 활성 셀의 수식 그래프와 계산 단계(그래프의 선행·후행 셀을 누르면 시트에서 강조하고 주변 셀까지 미리 보여 주며, 두 번 누르면 그 셀로 이동 — 다른 시트도 됨), 변경 기록과 되돌리기, AI 제안 미리 보기와 승인, SQL 미리 보기, 감사 로그를 봅니다. **KPI 바**는 선택 범위(셀 하나면 그 열)의 행 수·합계·중앙값·결측·이상치를, **통계 프로파일 모드**는 열 머리글의 결측 막대·분포 막대와 이상치 빨간 표시를 보여 줍니다. |
| 스마트 아웃라인 | **데이터 → 스마트 아웃라인 → 현재 열 값으로 묶기**: 같은 값이 이어지는 행을 그룹으로 묶고, 행 머리글의 화살표로 접으면 건수·합계·평균 요약 줄이 남습니다. |
| 암호화 | **데이터 → 보안 → 현재 열 암호화**로 AES-256-GCM 키를 만들거나 고릅니다. **제목 행 번호**에 적은 셀은 암호화하지 않아서 잠긴 뒤에도 열 이름이 보이고 SQL에서도 그 이름을 씁니다. 잠긴 열은 `****`로 보이고, **암호화된 열 잠금 해제**로 풀며 **모든 키 잠그기**로 다시 잠급니다. **현재 열의 키와 암호 바꾸기**는 열을 새 키·새 암호로 다시 암호화합니다. |
| 개인정보·감사 | **데이터 → 보안 → 개인정보(PII) 검사**(주민·법인등록번호, 카드, 계좌, 전화, 이메일, API 키), **감사 로그 내보내기**(JSON/CSV, 암호화 열은 가림). |
| 시나리오·병합 | **검토 → 새 시나리오 / 시나리오 전환 / 시나리오 병합**, **통합 문서 3방향 병합**(충돌은 셀마다 내 값/가져온 값 선택). |
| AI 초안 검토 | **검토 → AI 초안 검토** 또는 검사기의 **AI 제안** 탭: 바뀌는 셀과 다시 계산되는 셀을 보고, 체크 목록에서 고른 셀만 또는 전체를 승인하거나 거절합니다. |
| WASM 사용자 함수 | **파일 → WASM 사용자 함수 불러오기**로 `.wasm`을 등록하고 `=WASM("모듈", "함수", A1)`로 부릅니다. |
| 기능 패키지·외부 확장 | **파일 → 설정 → 기능 패키지**에서 프로필(**기본**·**연구**·**사무**·**전체**)을 전환해 메뉴·자동 완성을 정리합니다(계산은 막지 않으며 패키지 없는 PC에서도 캐시 값과 `extensions` 데이터가 보존됩니다). 내장 **계량경제(`ECON.*`)**, **Access 방식 데이터베이스**(`데이터 → 관계형 데이터베이스`: `.accdb/.mdb`·SQLite 가져오기, SQL·크로스탭, 폼·보고서), **Stata 명령 창**과 **MATLAB 명령 창**(`데이터` 메뉴, `STATA.RUN`·`MATLAB.EVAL`), **BI 대시보드(`데이터 → BI 대시보드`)**와 **파일 → 설정 → 외부 패키지 설치 및 관리**(Ed25519 서명 WASM·외부 프로세스 패키지)를 지원합니다. 자세한 내용은 [docs/PACKAGES.md](docs/PACKAGES.md) 참고. |
| 시트 지정 해제 | 시트 탭을 오른쪽 클릭하고 **BI 지정 해제 및 일반 시트로 전환** 또는 **DB 표 지정 해제**를 선택합니다. **데이터** 메뉴에서도 각 패키지의 지정 해제 명령을 사용할 수 있습니다. |
| 되돌리기 | `Ctrl+Z` / `Ctrl+Y`로 편집, 서식, 정렬, 행·열·시트 편집, 피벗, 가져오기, BI·DB 지정과 해제를 되돌리거나 다시 실행합니다. 암호화·키 잠금 뒤에는 평문이 남지 않도록 되돌리기 기록을 비웁니다. |
| 자동 저장 | 저장하지 않은 문서를 5분마다 복구용으로 저장하고, 비정상 종료 뒤 다음 실행에서 복구를 묻습니다. |

### 지원 함수 (스프레드시트 함수 491개 + STEM 62개 + 계량경제 11개 + DB 7개 + BI 6개 + Stata·MATLAB 각 1개)

- **동적 배열**: SORT, SORTBY, FILTER, UNIQUE, SEQUENCE, TRANSPOSE, VSTACK/HSTACK, TAKE/DROP, WRAPROWS/WRAPCOLS, EXPAND, 그리고 `=A1:A5*2`, `=SUMPRODUCT((B2:B9="서울")*C2:C9)` 같은 배열 계산. 결과는 옆 셀로 자동으로 펼쳐지고(spill), 자리가 막히면 `#SPILL!`. `=SUM(B2#)`는 현재 펼쳐진 범위 전체를 참조합니다. `=IF(B2#>10,B2#*2,0)`는 각 원소별로 조건을 계산합니다.

- **집계**: SUM, AVERAGE, MIN, MAX, COUNT, COUNTA, COUNTBLANK, PRODUCT, MEDIAN, SUMPRODUCT, LARGE, SMALL, STDEV(.S/.P), VAR(.S/.P)
- **조건부**: SUMIF(S), COUNTIF(S), AVERAGEIF(S), MAXIFS, MINIFS — `">=2000"`, `"<>서울"`, `"*과일*"` 같은 조건과 와일드카드 지원
- **찾기/참조**: VLOOKUP, HLOOKUP, XLOOKUP, INDEX, MATCH, XMATCH, LOOKUP, OFFSET, INDIRECT, ADDRESS, ROW(S), COLUMN(S), CHOOSE, FORMULATEXT, HYPERLINK, GETPIVOTDATA. `A1:INDEX(A:A,5)`처럼 계산으로 정한 범위도 됩니다
- **논리/정보**: IF, IFS, IFERROR, IFNA, SWITCH, AND, OR, NOT, XOR, ISBLANK, ISNUMBER, ISTEXT, ISERROR, ISNA
- **텍스트**: LEN, LEFT, RIGHT, MID (한글을 글자 단위로 계산), TRIM, UPPER, LOWER, PROPER, CONCAT, TEXTJOIN, SUBSTITUTE, REPLACE, FIND, SEARCH, REPT, EXACT, VALUE, NUMBERVALUE, TEXTSPLIT, TEXTBEFORE, TEXTAFTER, CLEAN, FIXED, DOLLAR, TEXT (`"#,##0"`, `"0.0%"`, `"yyyy년 m월 d일 (aaa)"` 등)
- **수학**: ROUND/ROUNDUP/ROUNDDOWN (엑셀과 같은 십진 반올림: `ROUND(2.675,2)=2.68`), INT, TRUNC, MOD, POWER, SQRT, EXP, LN, LOG, LOG10, ABS, SIGN, CEILING, FLOOR, PI, FACT, COMBIN, GCD, LCM, SUMX2MY2, SERIESSUM, 비트 연산(BITAND …), 진법 변환(DEC2BIN, BASE …)
- **공학**: CONVERT(엑셀 단위 이름과 k·M·m 같은 접두어), COMPLEX와 복소수 함수(IMSUM, IMPRODUCT, IMEXP, IMSQRT, IMARGUMENT …), 베셀 함수(BESSELJ/Y/I/K), ERF
- **통계 분포·검정**: NORM, T, CHISQ, F, BINOM, POISSON, GAMMA, BETA, LOGNORM, WEIBULL 등의 `.DIST`/`.INV`, T.TEST, F.TEST, CHISQ.TEST, Z.TEST, LINEST, LOGEST, TREND, GROWTH, FREQUENCY, PERCENTRANK, TRIMMEAN, SKEW.P, 글자를 0으로 세는 STDEVA·VARA 계열
- **여러 범위 묶음**: `=SUM((A1:A4,D1:D4))`, `=LARGE((A1:A4,D1:D4),2)`, `=INDEX((A1:B4,D1:E4),1,2,2)`, AREAS — `=A1:A4,D1:D4`처럼 정의한 이름과 `=LET(r,(A1:A4,D1:D4),SUM(r))`, LAMBDA 인수도 됩니다
- **날짜·시간**: TODAY, NOW(이 컴퓨터의 현지 시각), DATE, TIME, YEAR, MONTH, DAY, HOUR, MINUTE, SECOND, TIMEVALUE, DATEVALUE, WEEKDAY, EDATE, EOMONTH, DATEDIF, DAYS, NETWORKDAYS(.INTL), WORKDAY(.INTL), WEEKNUM, ISOWEEKNUM, YEARFRAC, DAYS360. `2026-03-15 18:30`처럼 입력하면 날짜+시간 값이 되고, 날짜 ± 소수(0.25 = 6시간), 날짜−날짜(시간 차이는 소수)를 계산합니다. 수식 안에서는 `YEAR("November 2026")`, `DATEVALUE("2026년 11월 5일")`처럼 Excel이 읽는 날짜 텍스트도 날짜로 계산합니다(셀에 저장된 텍스트는 그대로 텍스트입니다)
- **필터 연동 집계**: SUBTOTAL(1–11, 101–111), AGGREGATE(1–19, 옵션 0–7) — 필터로 숨긴 행, 직접 숨긴 행, 중첩 부분합, 오류 값을 골라서 제외. 그 밖에 MODE(.SNGL), PERCENTILE(.INC/.EXC), QUARTILE(.INC/.EXC)
- **재무**: PMT, IPMT, PPMT, PV, FV, NPER, RATE, NPV, IRR, XNPV, XIRR, MIRR, SLN, SYD, DB, DDB, VDB, AMORLINC, AMORDEGRC, EFFECT, NOMINAL, CUMIPMT, CUMPRINC, 채권(PRICE, YIELD, DURATION, MDURATION, ACCRINT, DISC, COUPNUM 등 COUP 계열, ODDFPRICE 등 ODD 계열, TBILL 계열) (Excel과 같은 배정밀도, Excel 2016이 직접 계산한 값과 대조)
- **조건 표 집계와 한글 금액**: DSUM, DAVERAGE, DCOUNT, DGET 등 데이터베이스 함수 12개, `NUMBERSTRING(1234567,1)` = 일백이십삼만사천오백육십칠, `TEXT(A1,"[DBNum4]")`, 바이트로 세는 LEFTB·MIDB·LENB 계열
- **이름과 함수 만들기**: LET(이름, 값, …, 계산), LAMBDA(매개변수, …, 계산) — `=LAMBDA(x, x*2)(5)`, `=LET(f, LAMBDA(x, x+1), f(f(1)))`. MAP, REDUCE, SCAN, BYROW, BYCOL, MAKEARRAY와 함께 씁니다. **수식 → 이름 정의 / 이름 관리자**로 범위·상수·수식에 이름을 붙이고(`=SUM(매출)*세율`), `=LAMBDA(…)`로 정의하면 함수처럼 부릅니다(`=부가세(100)`)
- **구조적 열 참조**: `=SUM(Sales[Revenue])`, 같은 시트에서 `=[@수량]*[@단가]`. 열 이름으로 찾으므로 열을 끼워 넣어도 깨지지 않고, 열 이름을 바꾸면 수식도 함께 바뀝니다. Excel로 내보낼 때는 `Sales!$C:$C`와 같은 행의 셀 주소로 바뀝니다
- **연산자/참조**: `+ - * / ^ & %`, 비교 연산, `A1`, `$A$1`, `A1:C10`, `A:A`(열 전체), `1:3`(행 전체), `시트!A1`, `'시트 이름'!A1`, `#N/A` 같은 오류 값

### 과학·공학·경제 계산 (STEM)

- **미분방정식**: `=ODE.SOLVE("dx/dt = a*x - b*x*y; dy/dt = d*x*y - g*y", "x=10, y=10", 50, 0.05, "RK45", "a=1.1, b=0.4, d=0.1, g=0.4")` 결과가 시계열 표로 펼쳐집니다. 평형점·안정성(`ODE.EQUILIBRIUM`), 반응-확산·파동 PDE도 있습니다.
- **Monte Carlo**: `=MC.SIM("max(S*exp((r-v^2/2)*T + v*sqrt(T)*Z) - K, 0)*exp(-r*T)", "Z~N(0,1)", 200000, 7, "S=100,K=100,r=0.05,v=0.2,T=1")` — 같은 시드면 항상 같은 결과(결정적 병렬).
- **행렬·최적화·금융·통계**: 고유값·SVD·행렬 지수, 마르코프·레온티예프, 제약 최적화·선형계획, 블랙–숄즈·이항 트리·VaR·효율적 투자선, 회귀·곡선 맞춤, 토네이도·Sobol 민감도, 트러스 FEM.
- **4시트 모형 템플릿**: `01_Control`(매개변수) → `02_Formula`(방정식) → `03_Data_Buffer`(시뮬레이션 결과) → `04_Dashboard`(분석).

함수 설명은 [docs/STEM.md](docs/STEM.md)에 있습니다.

### 엑셀보다 나은 점

- **입력 망가뜨리지 않기**: `00123`, `1-2`가 숫자/날짜로 바뀌지 않습니다.
- **정확한 계산**: 소수 9자리까지 Decimal128로 계산하므로 `=0.1+0.2=0.3`이 `TRUE`이고, 저장·불러오기·되돌리기에서 자릿수가 손실되지 않습니다.
- **단위 검사**: `kg + m` 같은 잘못된 계산을 `#UNIT!`로 막고 `g ↔ kg`, `min ↔ h`는 자동 환산합니다. 엑셀로 내보낼 때 단위는 숫자 서식으로 남습니다.
- **통화 안전 계산**: ISO 4217 통화를 단위로 씁니다. 환율표가 없으면 `KRW + USD`는 `#UNIT!`이고, 있으면 기준일 환율로 정확히 환산합니다.
- **열 데이터 계약과 격리**: 잘못된 행을 조용히 문자열로 바꾸지 않고 `_Quarantine_<시트>`로 분리합니다.
- **AI 제안 영향 미리보기**: AI가 바꾸자는 셀이 어떤 집계 셀을 얼마나 바꾸는지 반영 전에 보고, 셀 단위로 골라 승인합니다. 모든 변경에 사람/AI 구분과 권한 토큰이 해시 체인으로 기록됩니다.
- **열 암호화**: 민감한 열을 AES-256-GCM으로 암호화하면 AI·내보내기·SQL·통계 어디에서도 평문이 나가지 않습니다. 그 열을 읽는 수식의 결과도 마찬가지입니다(`.aegis`에는 결과를 저장하지 않고, 내보낼 때는 `****`로 씁니다). 키가 잠겨 있으면 합계 같은 결과도 0이 아니라 `****`로 보입니다.
- **안전한 최적화와 정리**: 최적화는 결과 값이 모두 같을 때만 적용하고, 지저분한 보고서 시트는 원본을 건드리지 않고 분석용 표로 바꿉니다.
- **시나리오 분기·병합**: Git처럼 시나리오를 나눠 고치고 비교·병합합니다. 같은 셀을 다르게 고친 곳만 충돌로 보여 줍니다.
- **VBA 대신 WASM**: 사용자 함수는 파일·네트워크에 접근할 수 없는 샌드박스에서 실행됩니다.

### Excel 파일 호환 범위

값·수식·날짜·열 너비·행 높이·숨긴 행/열·숨긴 시트·셀 서식(글꼴·색·테두리·숫자 형식·맞춤·줄 바꿈)·병합·링크·데이터 유효성 검사·자동 필터(범위와 조건)·틀 고정을 읽고 씁니다.

- **조건부 서식**: 비교·텍스트 포함·빈 셀·수식 규칙, 데이터 막대, 2·3색 눈금(3색은 50번째 백분위수가 중간점), 아이콘 집합(화살표·신호등·깃발·별 등, 거꾸로·아이콘만 보기 포함).
- **메모와 차트**: 메모, 세로·가로·누적 막대·꺾은선·원형·도넛·영역 차트(제목·축 제목·범례와 위치·눈금선·레이블·계열 이름·계열과 조각의 색·분산형의 선과 표식, 떨어진 열, 다른 시트의 데이터). 파일에 값도 함께 써서 미리 보기에서도 그려집니다. 방사형처럼 지원하지 않는 차트는 가져올 때 알려 줍니다.
- **피벗 테이블**: 워크시트 범위 하나를 행·열·필터·값 필드 여러 개로 요약합니다(합계·개수·평균·최대·최소 등, 압축 또는 표 형식). `GETPIVOTDATA`로 그 값을 읽습니다. 피벗 정의와 캐시를 함께 쓰므로 Excel에서도 새로 고칠 수 있습니다. 암호화된 열과 그 열을 읽는 수식의 결과는 피벗 원본으로 내보내지 않습니다.
- **시트 보호와 인쇄 설정**: 시트 보호(암호 해시 포함)·잠그지 않은 셀·수식 숨김, 용지·방향·여백·배율, 인쇄 영역·반복할 행/열·페이지 나누기, 머리글/바닥글, 탭 색, 눈금선 표시를 그대로 보존해 다시 내보냅니다. AegisSheet 안에서는 보호를 강제하지 않으며 인쇄 기능도 없습니다. 숨긴 시트는 화면에서도 숨고, 시트 탭을 오른쪽 클릭하면 **시트 숨기기 / 숨긴 시트 모두 표시**가 나옵니다.
- **열 이름**: 이름이 있는 열은 첫 행에 머리글을 넣고 숨은 이름 `_AegisSchemaHeader`로 표시합니다. 다시 열면 머리글이 열 이름으로 돌아갑니다.
- **반복 계산과 데이터 표**: 반복 계산 설정(횟수·변화 한도)을 `.xlsx`에서 읽고 씁니다. 가상 분석의 데이터 표는 `DATATABLE` 수식으로 읽어 입력이 바뀌면 다시 계산하고, 저장하면 Excel의 데이터 표로 돌아갑니다.
- **계산할 수 없는 함수**: Excel에만 있는 함수(`CUBEVALUE` 등)는 저장된 값을 보이고, 가져올 때 어느 셀인지 알려 줍니다. `convert --fail-on-formula-loss`는 이런 파일의 변환을 멈춥니다.
- **VBA**: `.xlsm`의 VBA 프로젝트와 코드 이름을 `.xlsm`·`.aegis`에 보존합니다. VBA를 `.xlsx`로 저장하려고 하면 거부합니다(`.xlsm` 또는 `.aegis`로 저장). VBA 편집과 실행에는 데스크톱 Excel이 필요합니다: **데이터 → Excel에서 VBA 매크로 편집·실행 (복사본)**이 `.xlsm` 사본을 저장해 Excel로 엽니다. VBA 서명·ActiveX 컨트롤은 보존 범위 밖입니다.
- 이 엔진이 계산하지 못하는 수식은 값으로 가져오고 개수를 알려 줍니다. `aegis convert --fail-on-formula-loss`는 이때 변환을 멈춥니다.

---

## 2.0에서 바뀐 점 (1.x 사용자 안내)

- **Rust로 다시 작성**: 1.x(C++)의 엔진·파일 형식·MCP 도구를 그대로 옮겼습니다. 1.x의 `.aegis`(v2·v3), 암호화된 열, 기록, 시나리오, AI 초안을 그대로 열고, 2.0이 저장한 파일도 1.x에서 열립니다. 설치 파일과 자동 업데이트는 1.x 설치본을 그대로 갱신합니다. 옮긴 과정과 확인 결과는 [docs/RUST_MIGRATION.md](docs/RUST_MIGRATION.md)에 있습니다.
- **셀에 입력한 소수**(`0.1`)도 Decimal128로 저장되어 `=A1+A2=0.3`이 `TRUE`입니다.
- **명령줄 도구**가 `aegis_cli.exe <명령>` 형식으로 바뀌었습니다(아래 참고). 1.x의 `--xlsx-info`, `--to-xlsx`, `--from-xlsx`, `--bench`는 `open`, `convert`, `bench`가 대신합니다.
- **1.x 화면 기능**: 오른쪽 검사기 패널, 통계 프로파일 모드·이상치 강조·KPI 바·스마트 아웃라인, 수식 X-Ray 화살표와 병목 셀, 함수 이름 자동 완성과 인수 안내, 셀 클릭으로 참조 넣기, `Alt+Enter` 줄 나누기, 서식 복사 붓, 테두리 색, 가져오기 직후 PII 배너, 키 암호 변경, CSV 가져오기 옵션 창, 붙여넣기·채우기 뒤 ▾ 옵션 단추, AI 초안의 셀 체크 목록, VBA를 Excel 사본으로 열기를 2.0 앱에도 옮겼습니다. 검사기 패널을 열어 두었는지와 너비, KPI 바는 1.x처럼 `settings.txt`에 남습니다.

## 명령줄 도구 (`aegis_cli.exe`, 빌드 이름 `aegis`)

```powershell
aegis_cli.exe template stem                          # 4시트 STEM 모형 (db, bi 템플릿도 지원)
aegis_cli.exe eval "=EIGEN({2,1;1,3})"               # 수식 하나 계산
aegis_cli.exe eval "=ECON.HPFILTER({10;12;15;14;18;22}, 100)"
aegis_cli.exe convert data.xlsx data.aegis           # 형식 변환 (.aegis .xlsx .xlsm .csv .jsonl)
aegis_cli.exe db import shop.aegis shop.accdb         # Access·SQLite 파일 가져오기
aegis_cli.exe db query shop.aegis "SELECT TOP 5 * FROM Orders ORDER BY amount DESC"
aegis_cli.exe db check db.aegis                      # DB 관계 무결성 검사 (write, make-table, group-report, export 지원)
aegis_cli.exe db write shop.aegis "UPDATE Orders SET qty = 3 WHERE id = 1"   # 초안으로 저장
aegis_cli.exe draft shop.aegis                       # 승인 대기 중인 초안 보기 (show, approve, reject)
aegis_cli.exe stata analysis.do --book data.xlsx     # Stata 문법 do 파일 실행
aegis_cli.exe matlab script.m --book data.xlsx       # MATLAB 문법 스크립트 실행
aegis_cli.exe bi refresh bi.aegis --slicer region --select 서울
aegis_cli.exe iterate loan.aegis on --count 1000 --delta 1e-7   # 순환 참조 반복 계산 켜기
aegis_cli.exe pivot sales.xlsx --sheet 매출 --by 지역,담당 --across 분기 --values sum:금액,average:수량   # 피벗 테이블 만들기
aegis_cli.exe pkg list                               # 제3자 WASM/프로세스 패키지 관리 (install, keygen, trust)
aegis_cli.exe pii data.aegis                         # 개인정보 열 찾기
aegis_cli.exe validate-schema schema.json data.csv --output checked.aegis
aegis_cli.exe merge base.aegis ours.aegis theirs.aegis --output merged.aegis
aegis_cli.exe sql data.aegis "SELECT region, SUM(sales) FROM Sheet1 GROUP BY region"
aegis_cli.exe bench                                  # 200만 행 벤치마크
```

전체 명령은 `aegis_cli.exe help`로, 명령 하나의 사용법은 `aegis_cli.exe draft --help`처럼 봅니다: 수식·스크립트(`eval`, `book`, `template`, `functions`), 파일(`open`, `convert`, `import-jsonl`, `encrypt`, `decrypt`, `pii`, `audit`), 데이터 품질(`validate-schema` — 종료 코드 0 통과, 2 위반, 1 오류; `optimize`; `bench`), 버전과 분석(`branch`, `draft`, `diff`, `merge`, `sql`, `tidy`, `brief`, `xray`, `wasm`). 암호는 명령줄 인자로 받지 않고 환경 변수 `AEGIS_PASSPHRASE`(또는 `--pass-env 이름`)로 받습니다.

## AI(MCP) 연결

`aegis_mcp_server.exe`(빌드 이름 `aegis-mcp`)는 MCP(JSON-RPC 2.0) 서버입니다. 처음 연결한 AI도 바로 쓸 수 있도록 연결할 때 사용 요령(`instructions`)을 보내고, 안내 도구 `get_guide`(주소 쓰는 법, 초안 승인 규칙, 도구별 용도, STEM 수식 작성법 — [docs/AI_GUIDE.md](docs/AI_GUIDE.md)와 같은 내용, 리소스 `aegis://guide`), `list_functions`(함수 목록·분류·검색), `describe_function`(인수, 검증된 예제와 그 결과), `try_formula`(빈 연습용 통합 문서에서 수식을 계산하고 실패 이유까지 반환)를 맨 앞에 둡니다. 통합 문서 도구: 스키마·범위 읽기, SQL, `tidy_sheet`, `import_xlsx`, `simulate_proposal`, `propose_batch_patch`, `get_staging_diff`, `inspect_dag`, `inspect_formula_lineage`, `debug_formula`, `get_scientific_briefing`(열 프로파일·이상치·상관관계, 암호화 열은 `****`), `list_audit_log`, `run_wasm_udf`, `db_query`, `db_write`(초안), `run_stata`·`run_matlab`(파일 접근 없음, 셀 변경은 초안).

- **열린 창에 연결**: 데스크톱 앱의 **검토 → AI 에이전트 연결 (MCP 파이프)**를 켜고 **MCP 설정 JSON 복사**로 설정을 복사합니다. 에이전트는 창에 열린 통합 문서를 보고, 바꾸자는 내용은 **검토 → AI 초안 검토**에 쌓입니다(`Ctrl+Z`로 한 번에 되돌릴 수 있음). 이 설정은 그 창의 프로세스에 연결되므로 앱을 다시 시작하면 다시 복사합니다.
- **파일에 연결**: 아래처럼 `--file`로 문서를 지정하면 서버가 직접 열고 변경과 초안을 그 파일에 저장합니다. `--auto-approve`를 더하면 제안이 검사를 통과하는 즉시 반영되고, `--read-only`, `--sheets A,B`, `--max-cells N`으로 범위를 좁힙니다.

```json
{
  "mcpServers": {
    "aegissheet": {
      "command": "<AegisSheet 설치 폴더>\\aegis_mcp_server.exe",
      "args": ["--stdio", "--file", "C:\\path\\to\\your_data.aegis", "--max-cells", "50", "--allow-wasm"]
    }
  }
}
```

## 빌드 & 테스트

[Rust](https://rustup.rs) 1.87 이상과 C 컴파일러(내장 SQLite 빌드용: Windows는 Visual Studio Build Tools, Linux·macOS는 gcc·clang)가 필요합니다.

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace --release
target\release\aegis-gui.exe --smoke-test
```

실행 파일은 `target\release\`에 `aegis-gui.exe`(데스크톱 앱), `aegis.exe`(명령줄 도구), `aegis-mcp.exe`(MCP 서버)로 생깁니다. 이 저장소를 고치는 AI 코딩 에이전트용 안내(크레이트 구조, 검사 명령, 규칙, 함수·도구 추가 방법)는 [AGENTS.md](AGENTS.md)에 있습니다. `AegisSheet.bat`은 이 폴더의 앱도 찾아 실행합니다. `aegis-gui.exe --smoke-test`는 숨은 창에서 서식·차트·필터, 검사기 패널·KPI 바·프로파일·아웃라인·X-Ray·자동 완성과 라이브 MCP 파이프를 확인하고, `--snapshot 그림.png`는 그 화면을 창 없이 PNG로 그립니다. GitHub Actions가 push·PR마다 Windows와 Ubuntu에서 서식 검사·clippy·테스트·명령줄·MCP 확인과 GUI 스모크 테스트를 실행하고, `v*.*.*` 태그를 올리면 설치 파일(`Setup.exe`)과 포터블 ZIP을 Releases에 게시합니다. 구조와 신뢰 경계는 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)에 있습니다.

## 라이선스

[MIT License](LICENSE)
