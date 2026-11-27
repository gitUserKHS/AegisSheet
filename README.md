# AegisSheet

**AegisSheet**는 엑셀처럼 쓰면서도 엑셀이 못 하는 것(정확한 계산, 단위 검사, 열 단위 암호화, 변경 기록, AI 제안 검토)을 더한 Windows 데스크톱 스프레드시트입니다.
C++20 + Direct2D/DirectWrite + Windows CNG(AES-256-GCM)로 만들었고 외부 라이브러리가 필요 없습니다.

---

## 빠른 시작

1. `AegisSheet.bat`을 실행하거나 `build\aegis_gui.exe [파일.aegis | 파일.xlsx | 파일.csv]`를 실행합니다.
2. **예제(M) → 예제 통합 문서 불러오기**를 눌러 `Functions` 시트(VLOOKUP·SUMIFS·TEXT 등)와 `대시보드` 시트(서식·조건부 서식·필터·동적 배열·차트)를 확인하세요.
3. **F1**로 단축키를, **도움말 → 함수 목록**으로 사용 가능한 함수 전체를 볼 수 있습니다.

### 엑셀처럼 쓰기

| 하고 싶은 일 | 방법 |
|---|---|
| 엑셀 파일 열기 | `Ctrl+O` → `.xlsx` 선택, 또는 창으로 끌어다 놓기 |
| 엑셀로 저장 | **Excel 내보내기** 버튼, 또는 다른 이름으로 저장에서 `.xlsx` 선택 (이후 `Ctrl+S`도 `.xlsx`로 저장) |
| 엑셀 시트를 현재 문서에 추가 | 파일 → Excel 시트 가져오기 |
| 셀 복사/붙여넣기 | `Ctrl+C`/`Ctrl+V` — 엑셀과 탭 구분 형식으로 호환, 수식은 상대 참조가 자동으로 이동 |
| 아래로/오른쪽으로 채우기 | `Ctrl+D` / `Ctrl+R` |
| 되돌리기 | `Ctrl+Z` / `Ctrl+Y` — **정렬, 행 삽입/삭제, 시트 추가/삭제/이름 변경, 열 설정, 가져오기도 모두 되돌릴 수 있습니다** |
| 행 삽입/삭제, 정렬 | 셀/열 머리글 오른쪽 클릭 — 이 시트를 가리키는 **모든 수식의 참조가 엑셀처럼 자동 조정**됩니다 |
| 형식·단위·암호화 지정 | 열 머리글 더블클릭 |
| 셀 서식 | 두 번째 도구 모음: 굵게/기울임/밑줄(`Ctrl+B/I/U`), 글자색·채우기, 표시 형식(`#,##0`, `0.00`, `%`, `₩`, 날짜, 사용자 지정), 맞춤 |
| 조건부 서식 | **조건부 서식 ▾** → `>=1000`, `<0`, `서울`, `*역*`, `서울\|부산` 같은 조건으로 셀 강조 |
| 필터 | **필터**(`Ctrl+Shift+L`) → 머리글의 ▾ 단추로 열마다 조건 지정. 숨겨진 행은 건너뛰고 상태 표시줄에 "N행 중 M행 표시" |
| 차트 | 데이터를 선택하고 **차트 ▾** → 세로/가로 막대, 꺾은선, 원형. 끌어서 이동, 모서리로 크기 조절, 오른쪽 클릭으로 제목·종류 변경, `Delete`로 삭제 |
| 열 삽입/삭제 | **열 삽입/열 삭제** 단추 또는 열 머리글 오른쪽 클릭 — 수식 참조·서식·필터·차트가 함께 이동 |
| 시트 이동 | `Ctrl+PgDn` / `Ctrl+PgUp` |
| 선택 영역 합계 | 범위를 드래그하면 하단 상태 표시줄에 개수/합계/평균 표시 |

### 지원 함수 (약 100개)

- **동적 배열**: SORT, SORTBY, FILTER, UNIQUE, SEQUENCE, TRANSPOSE, 그리고 `=A1:A5*2`, `=SUMPRODUCT((B2:B9="서울")*C2:C9)` 같은 배열 계산. 결과는 옆 셀로 자동으로 펼쳐지고(spill), 자리가 막히면 `#SPILL!`

- **집계**: SUM, AVERAGE, MIN, MAX, COUNT, COUNTA, COUNTBLANK, PRODUCT, MEDIAN, SUMPRODUCT, LARGE, SMALL, STDEV(.S/.P), VAR(.S/.P)
- **조건부**: SUMIF(S), COUNTIF(S), AVERAGEIF(S), MAXIFS, MINIFS — `">=2000"`, `"<>서울"`, `"*과일*"` 같은 조건과 와일드카드 지원
- **찾기/참조**: VLOOKUP, HLOOKUP, XLOOKUP, INDEX, MATCH, ROW(S), COLUMN(S), CHOOSE
- **논리/정보**: IF, IFS, IFERROR, IFNA, SWITCH, AND, OR, NOT, XOR, ISBLANK, ISNUMBER, ISTEXT, ISERROR, ISNA
- **텍스트**: LEN, LEFT, RIGHT, MID (한글을 글자 단위로 계산), TRIM, UPPER, LOWER, PROPER, CONCAT, TEXTJOIN, SUBSTITUTE, REPLACE, FIND, SEARCH, REPT, EXACT, VALUE, TEXT (`"#,##0"`, `"0.0%"`, `"yyyy년 m월 d일 (aaa)"` 등)
- **수학**: ROUND/ROUNDUP/ROUNDDOWN (엑셀과 같은 십진 반올림: `ROUND(2.675,2)=2.68`), INT, TRUNC, MOD, POWER, SQRT, EXP, LN, LOG, LOG10, ABS, SIGN, CEILING, FLOOR, PI
- **날짜**: TODAY, DATE, YEAR, MONTH, DAY, WEEKDAY, EDATE, EOMONTH, DATEDIF, DAYS, 날짜 ± 숫자, 날짜 − 날짜
- **연산자/참조**: `+ - * / ^ & %`, 비교 연산, `A1`, `$A$1`, `A1:C10`, `A:A`(열 전체), `시트!A1`, `'시트 이름'!A1`, `#N/A` 같은 오류 값

### 엑셀보다 나은 점

- **입력 망가뜨리지 않기**: `00123`, `1-2`가 숫자/날짜로 바뀌지 않습니다.
- **정확한 계산**: Decimal128(소수 9자리 고정) 열, 저장·불러오기·되돌리기에서도 실수 자릿수가 손실되지 않습니다.
- **단위 검사**: `kg + m` 같은 잘못된 계산을 `#UNIT!`로 막고 `g ↔ kg`, `min ↔ h`는 자동 환산합니다. 엑셀로 내보낼 때 단위는 숫자 서식으로 남습니다.
- **200만 행 이상**: 희소 열 저장 + AVX2 SIMD 집계 (`SUM(A1:A2000000)` 0.2 ms 수준).
- **열 단위 AES-256-GCM 암호화**: 잠긴 열은 `****`로 보이며 AI(MCP)에는 항상 가려집니다.
- **변경 기록·AI 제안 검토**: 셀별 기록과 되돌리기, AI가 제안한 수정은 사람이 승인해야 반영됩니다.

### Excel 파일 호환 범위

값·수식(공유 수식, 동적 배열 포함)·날짜·열 너비·**셀 서식(글꼴·색·채우기·맞춤·표시 형식)·조건부 서식·자동 필터·차트(막대·꺾은선·원형)**를 읽고 씁니다. 저장하는 파일은 DEFLATE로 압축됩니다. 병합 셀, 테두리, 피벗 테이블, 매크로는 아직 지원하지 않습니다.

---

## 이번 업그레이드에서 바뀐 점 (호환성 안내)

- **암호화 데이터 보호 방식 개선 (AAD v2)**: 예전에는 시트·열 이름과 행 번호를 암호에 묶어서 이름 변경/행 삽입·삭제/정렬을 하면 암호화된 셀을 다시는 열 수 없었습니다. 이제 열마다 바뀌지 않는 고유 ID를 사용하므로 이런 편집에도 안전합니다.
  - 이전 버전 파일의 암호화 열은 **키를 한 번 잠금 해제하면 자동으로 새 방식으로 변환**됩니다. 변환 전 잠긴 상태에서는 데이터 손상을 막기 위해 해당 시트의 구조 변경을 거부합니다.
  - 열 위치 바인딩을 없앤 대신, 파일을 직접 조작해 같은 열 안에서 암호문 행을 맞바꾸는 공격은 막지 않습니다(값 위조·다른 열로의 이동은 여전히 차단).
- **기존 열을 암호화하면 과거 변경 기록 속 평문도 지웁니다.** 이전 버전으로 저장된 파일도 불러올 때 같은 정리가 적용되고, 다음 저장 때 반영됩니다.
- **새 키의 PBKDF2 반복 횟수 600,000회** (OWASP 권장). 기존 키는 파일에 저장된 반복 횟수를 그대로 사용합니다.
- **암호 확인 입력** 추가: 암호를 잊으면 복구할 수 없으므로 두 번 입력받습니다.
- `.aegis` 파일 형식 version 2 (숫자는 정확한 왕복 표현으로 저장). 새 버전으로 저장한 파일 중 암호화 열은 이전 버전에서 열 수 없습니다.
- MCP Named Pipe: 원격(SMB) 클라이언트 거부, 파이프 인스턴스를 재사용해 이름 가로채기 방지, 요청 크기 제한. 범위가 제한된 AI 토큰은 범위 밖 시트의 diff를 볼 수 없습니다.

---

## 빌드 & 테스트

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build.ps1 -RunTests
```

Visual Studio 2026(18) Community의 MSVC와 CMake/Ninja를 사용합니다. 테스트는 27개 묶음(암호화 보존, 수식 참조 조정, 구조 편집 되돌리기, 함수 호환성, 숫자 무손실, DEFLATE 압축/해제, xlsx 왕복, 서식·조건부 서식·필터·차트, 동적 배열·열 삽입/삭제 포함)입니다.

### 실행 파일 (`build\`)

- `aegis_gui.exe` — 데스크톱 스프레드시트 (`--smoke-test` 지원)
- `aegis_tests.exe` — 자동 테스트
- `aegis_cli.exe`
  - `--bench` 200만 행 SIMD 벤치마크
  - `--xlsx-info 파일.xlsx` 엑셀 파일을 읽어 요약 출력
  - `--to-xlsx 입력.aegis|--demo 출력.xlsx` / `--from-xlsx 입력.xlsx 출력.aegis` 변환
- `aegis_mcp_server.exe` — MCP JSON-RPC 2.0 서버 (`--stdio` 또는 `--pipe <name>`, `--file <path.aegis>`, `--demo`, `--csv <sheet>:<path>`)

## AI(MCP) 연결

GUI의 **감사 로그** 탭 또는 **AI / MCP → MCP 설정 JSON 복사**로 현재 통합 문서를 가리키는 설정을 복사할 수 있습니다. 직접 설정할 때:

```json
{
  "mcpServers": {
    "aegissheet": {
      "command": "<설치 폴더>\\build\\aegis_mcp_server.exe",
      "args": ["--stdio", "--file", "C:\\path\\to\\your_data.aegis", "--max-cells", "50", "--allow-wasm"]
    }
  }
}
```
