//! One line about every function in Korean, for the function list and the completion of the
//! editor. The registry itself documents functions in English for agents.

use std::collections::HashMap;
use std::sync::OnceLock;

/// What a function is for, in Korean.
pub fn about(name: &str) -> Option<&'static str> {
    static ALL: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    ALL.get_or_init(|| lines().collect()).get(name).copied()
}

fn lines() -> impl Iterator<Item = (&'static str, &'static str)> {
    TEXT.lines().filter_map(|l| l.split_once(' '))
}

const TEXT: &str = "\
ABS 절댓값
ACCRINT 정기적으로 이자를 주는 채권의 경과 이자
ACCRINTM 만기에 이자를 주는 채권의 경과 이자
ACOS 아크코사인 (라디안)
ACOSH 역쌍곡코사인
ACOT 아크코탄젠트 (라디안)
ACOTH 역쌍곡코탄젠트
ADDRESS 행과 열 번호로 셀 주소 글자 만들기
AGGREGATE 오류나 숨긴 행을 빼고 합계·평균 등 집계
AMORDEGRC 프랑스식 체감 감가상각비
AMORLINC 프랑스식 정액 감가상각비
AND 모든 조건이 참이면 TRUE
ARABIC 로마 숫자를 숫자로
AREAS 참조에 든 범위의 개수
ASC 전각 영문·숫자를 반각으로
ASIN 아크사인 (라디안)
ASINH 역쌍곡사인
ATAN 아크탄젠트 (라디안)
ATAN2 x, y 좌표로 구하는 각도 (라디안)
ATANH 역쌍곡탄젠트
AVEDEV 평균에서 떨어진 거리의 평균 (평균 편차)
AVERAGE 평균
AVERAGEA 글자는 0, TRUE는 1로 센 평균
AVERAGEIF 조건에 맞는 셀의 평균
AVERAGEIFS 여러 조건에 모두 맞는 셀의 평균
AVG 평균 (AVERAGE와 같음)
BAHTTEXT 금액을 태국어 글자로
BASE 숫자를 다른 진법의 글자로
BESSELI 수정 베셀 함수 I
BESSELJ 베셀 함수 J
BESSELK 수정 베셀 함수 K
BESSELY 베셀 함수 Y
BETA.DIST 베타 분포
BETA.INV 베타 누적 분포의 역함수
BETADIST 베타 누적 분포 (이전 이름)
BETAINV 베타 분포의 역함수 (이전 이름)
BIN2DEC 2진수를 10진수로
BIN2HEX 2진수를 16진수로
BIN2OCT 2진수를 8진수로
BINOM.DIST 이항 분포 확률
BINOM.DIST.RANGE 성공 횟수가 범위 안에 들 이항 확률
BINOM.INV 누적 이항 분포가 기준값 이상이 되는 최소 성공 횟수
BINOMDIST 이항 분포 확률 (이전 이름)
BITAND 비트 단위 AND
BITLSHIFT 비트를 왼쪽으로 옮기기
BITOR 비트 단위 OR
BITRSHIFT 비트를 오른쪽으로 옮기기
BITXOR 비트 단위 XOR
BYCOL 열마다 LAMBDA를 적용
BYROW 행마다 LAMBDA를 적용
CEILING 배수로 올림
CEILING.MATH 배수로 올림 (음수 방향 선택)
CEILING.PRECISE 배수로 올림 (부호와 관계없이 위로)
CELL 셀의 주소, 내용, 표시 형식 등의 정보
CHAR 코드 번호에 해당하는 문자
CHIDIST 카이제곱 분포 오른쪽 확률 (이전 이름)
CHIINV 카이제곱 분포 오른쪽 확률의 역함수 (이전 이름)
CHISQ.DIST 카이제곱 분포
CHISQ.DIST.RT 카이제곱 분포 오른쪽 확률
CHISQ.INV 카이제곱 분포의 역함수
CHISQ.INV.RT 카이제곱 분포 오른쪽 확률의 역함수
CHISQ.TEST 카이제곱 독립성 검정의 p값
CHITEST 카이제곱 독립성 검정의 p값 (이전 이름)
CHOOSE 번호로 값 고르기
CHOOSECOLS 범위에서 원하는 열만 고르기
CHOOSEROWS 범위에서 원하는 행만 고르기
CLEAN 인쇄할 수 없는 문자 지우기
CODE 첫 문자의 코드 번호
COLUMN 열 번호
COLUMNS 범위의 열 수
COMBIN 조합의 수 (순서 없음)
COMBINA 중복 조합의 수
COMPLEX 실수부와 허수부로 복소수 만들기
CONCAT 글자와 범위 이어 붙이기
CONCATENATE 글자 이어 붙이기
CONFIDENCE 모평균 신뢰 구간의 폭 (정규 분포, 이전 이름)
CONFIDENCE.NORM 모평균 신뢰 구간의 폭 (정규 분포)
CONFIDENCE.T 모평균 신뢰 구간의 폭 (t 분포)
CONVERT 단위 바꾸기 ("lbm", "kg" 같은 엑셀 단위 이름)
CONVERT_FX 통화 바꾸기 (통합 문서에 넣은 환율)
CONVERT_UNIT 단위 바꾸기 (예: km를 m로)
CORREL 상관 계수
COS 코사인
COSH 쌍곡코사인
COT 코탄젠트
COTH 쌍곡코탄젠트
COUNT 숫자가 든 셀의 개수
COUNTA 비어 있지 않은 셀의 개수
COUNTBLANK 빈 셀의 개수
COUNTIF 조건에 맞는 셀의 개수
COUNTIFS 여러 조건에 모두 맞는 셀의 개수
COUPDAYBS 이자 기간 시작부터 결산일까지의 날수
COUPDAYS 결산일이 든 이자 기간의 날수
COUPDAYSNC 결산일부터 다음 이자 지급일까지의 날수
COUPNCD 결산일 다음의 이자 지급일
COUPNUM 결산일부터 만기일까지 남은 이자 지급 횟수
COUPPCD 결산일 직전의 이자 지급일
COVAR 모집단 공분산 (이전 이름)
COVARIANCE.P 모집단 공분산
COVARIANCE.S 표본 공분산
CRITBINOM 누적 이항 분포가 기준 이상이 되는 가장 작은 값 (이전 이름)
CSC 코시컨트
CSCH 쌍곡코시컨트
CUMIPMT 기간 사이에 낸 이자의 합
CUMPRINC 기간 사이에 갚은 원금의 합
DATE 연·월·일로 날짜 만들기
DATATABLE 입력 셀에 값을 하나씩 넣어 본 결과 표 (엑셀의 데이터 표)
DATEDIF 두 날짜 사이의 연·월·일 수
DATESTRING 날짜를 26년12월24일 같은 글자로
DATEVALUE 글자로 된 날짜를 날짜로
DAVERAGE 조건 범위에 맞는 레코드의 평균
DAY 날짜의 일
DAYS 두 날짜 사이의 일수
DAYS360 1년을 360일로 본 일수
DB 정률법 감가상각 (고정 비율)
DBCS 반각 영문·숫자를 전각으로
DCOUNT 조건 범위에 맞는 레코드의 숫자 개수
DCOUNTA 조건 범위에 맞는 레코드의 비어 있지 않은 셀 개수
DDB 이중 체감법 감가상각
DEC2BIN 10진수를 2진수로
DEC2HEX 10진수를 16진수로
DEC2OCT 10진수를 8진수로
DECIMAL 다른 진법의 글자를 10진수로
DEGREES 라디안을 도로
DELTA 두 값이 같으면 1, 다르면 0
DEVSQ 평균과의 차이를 제곱한 합 (편차 제곱합)
DGET 조건 범위에 맞는 단 하나의 레코드 값
DISC 채권의 할인율
DMAX 조건 범위에 맞는 레코드의 최댓값
DMIN 조건 범위에 맞는 레코드의 최솟값
DOLLAR 통화 형식의 글자로
DOLLARDE 분수로 적은 시세를 소수로
DOLLARFR 소수로 적은 시세를 분수로
DPRODUCT 조건 범위에 맞는 레코드의 곱
DROP 앞뒤의 행이나 열 버리기
DSTDEV 조건 범위에 맞는 레코드의 표본 표준편차
DSTDEVP 조건 범위에 맞는 레코드의 모집단 표준편차
DSUM 조건 범위에 맞는 레코드의 합계
DURATION 채권의 듀레이션 (맥컬리, 연)
DVAR 조건 범위에 맞는 레코드의 표본 분산
DVARP 조건 범위에 맞는 레코드의 모집단 분산
EDATE 몇 달 뒤나 앞의 날짜
EFFECT 명목 이율을 실효 이율로
ENCODEURL 글자를 웹 주소에 쓰는 꼴(%EA…)로
EOMONTH 몇 달 뒤나 앞 달의 마지막 날
ERF 오차 함수
ERF.PRECISE 오차 함수 (0부터 x까지)
ERFC 여오차 함수
ERFC.PRECISE 여오차 함수
ERROR.TYPE 오류 종류의 번호
EVEN 가장 가까운 짝수로 올림
EXACT 대소문자까지 같은 글자인지
EXP e의 거듭제곱
EXPAND 배열을 더 큰 크기로 늘리기
EXPON.DIST 지수 분포
EXPONDIST 지수 분포 (이전 이름)
F.DIST F 분포
F.DIST.RT F 분포 오른쪽 확률
F.INV F 분포의 역함수
F.INV.RT F 분포 오른쪽 확률의 역함수
F.TEST 두 집단의 분산이 같은지 F 검정
FACT 계승 (팩토리얼)
FACTDOUBLE 이중 계승
FALSE 논리값 거짓
FDIST F 분포 오른쪽 확률 (이전 이름)
FILTER 조건에 맞는 행만 뽑기
FIND 글자의 위치 (대소문자 구분)
FINDB 글자의 바이트 위치 (대소문자 구분)
FINV F 분포 오른쪽 확률의 역함수 (이전 이름)
FISHER 피셔 변환
FISHERINV 피셔 역변환
FIXED 소수 자리를 고정한 글자로
FLOOR 배수로 내림
FLOOR.MATH 배수로 내림 (음수 방향 선택)
FLOOR.PRECISE 배수로 내림 (부호와 관계없이 아래로)
FORECAST 직선 추세로 예측한 값 (이전 이름)
FORECAST.LINEAR 직선 추세로 예측한 값
FORMULATEXT 셀의 수식을 글자로
FREQUENCY 구간별 개수 (도수 분포)
FTEST 두 집단의 분산이 같은지 F 검정 (이전 이름)
FV 미래 가치 (적금, 투자)
FVSCHEDULE 기간마다 다른 이율로 구하는 미래 가치
GAMMA 감마 함수
GAMMA.DIST 감마 분포
GAMMA.INV 감마 누적 분포의 역함수
GAMMADIST 감마 분포 (이전 이름)
GAMMAINV 감마 분포의 역함수 (이전 이름)
GAMMALN 감마 함수의 자연로그
GAMMALN.PRECISE 감마 함수의 자연로그
GAUSS 표준 정규 분포에서 평균부터 z까지의 확률
GCD 최대공약수
GEOMEAN 기하 평균
GESTEP 기준값 이상이면 1
GETPIVOTDATA 피벗 테이블에 요약된 값 찾기
GROWTH 지수 추세로 예측한 값
HARMEAN 조화 평균
HEX2BIN 16진수를 2진수로
HEX2DEC 16진수를 10진수로
HEX2OCT 16진수를 8진수로
HLOOKUP 첫 행에서 찾아 아래 행의 값 가져오기
HOUR 시각의 시
HSTACK 배열을 옆으로 이어 붙이기
HYPERLINK 누르면 열리는 링크
HYPGEOM.DIST 초기하 분포
HYPGEOMDIST 초기하 분포 (이전 이름)
IF 조건에 따라 다른 값
IFERROR 오류이면 대신할 값
IFNA #N/A이면 대신할 값
IFS 여러 조건 가운데 처음 참인 값
IMABS 복소수의 절댓값
IMAGINARY 복소수의 허수부
IMARGUMENT 복소수의 편각 (라디안)
IMCONJUGATE 켤레 복소수
IMCOS 복소수의 코사인
IMCOSH 복소수의 쌍곡코사인
IMCOT 복소수의 코탄젠트
IMCSC 복소수의 코시컨트
IMCSCH 복소수의 쌍곡코시컨트
IMDIV 복소수 나눗셈
IMEXP 복소수의 지수 함수
IMLN 복소수의 자연로그
IMLOG10 복소수의 상용로그
IMLOG2 복소수의 밑이 2인 로그
IMPOWER 복소수의 거듭제곱
IMPRODUCT 복소수의 곱
IMREAL 복소수의 실수부
IMSEC 복소수의 시컨트
IMSECH 복소수의 쌍곡시컨트
IMSIN 복소수의 사인
IMSINH 복소수의 쌍곡사인
IMSQRT 복소수의 제곱근
IMSUB 복소수 뺄셈
IMSUM 복소수의 합
IMTAN 복소수의 탄젠트
INDEX 행과 열 번호로 값 가져오기
INDIRECT 글자로 쓴 주소의 셀
INT 정수로 내림
INTERCEPT 회귀 직선의 y절편
INTRATE 만기까지 투자한 채권의 이율
IPMT 대출 상환금 가운데 이자
IRR 내부 수익률
ISBLANK 빈 셀인지
ISERR #N/A가 아닌 오류인지
ISERROR 오류인지
ISEVEN 짝수인지
ISFORMULA 수식이 든 셀인지
ISLOGICAL 논리값인지
ISNA #N/A 오류인지
ISNONTEXT 글자가 아닌지
ISNUMBER 숫자인지
ISO.CEILING 배수로 올림 (부호와 관계없이 위로)
ISODD 홀수인지
ISOWEEKNUM ISO 주 번호
ISPMT 원금 균등 상환의 이자
ISREF 참조인지
ISTEXT 글자인지
KURT 첨도 (분포의 뾰족한 정도)
LARGE k번째로 큰 값
LCM 최소공배수
LEFT 왼쪽부터 글자 가져오기
LEFTB 왼쪽에서 바이트 수만큼 (한글은 2)
LEN 글자 수
LENB 바이트 수 (한글은 2)
LET 수식 안에서 이름 붙여 쓰기
LINEST 직선 회귀의 계수와 통계
LN 자연로그
LOG 로그 (밑 지정)
LOG10 상용로그
LOGEST 지수 회귀의 계수와 통계
LOGINV 로그 정규 분포의 역함수 (이전 이름)
LOGNORM.DIST 로그 정규 분포
LOGNORM.INV 로그 정규 분포의 역함수
LOGNORMDIST 로그 정규 누적 분포 (이전 이름)
LOOKUP 정렬된 범위에서 찾아 값 가져오기
LOWER 소문자로
MAKEARRAY LAMBDA로 배열 만들기
MAP 값마다 LAMBDA를 적용
MATCH 값이 있는 위치 (몇 번째인지)
MAX 최댓값
MAXA 글자는 0, TRUE는 1로 본 최댓값
MAXIFS 조건에 맞는 셀의 최댓값
MDURATION 채권의 수정 듀레이션
MEDIAN 중앙값
MID 가운데 글자 가져오기
MIDB 가운데에서 바이트 수만큼 (한글은 2)
MIN 최솟값
MINA 글자는 0, TRUE는 1로 본 최솟값
MINIFS 조건에 맞는 셀의 최솟값
MINUTE 시각의 분
MIRR 재투자 이율을 넣은 수정 내부 수익률
MOD 나눗셈의 나머지
MODE 가장 많이 나온 값 (최빈값, 이전 이름)
MODE.MULT 가장 많이 나온 값 모두
MODE.SNGL 가장 많이 나온 값 (최빈값)
MONTH 날짜의 월
MROUND 배수로 반올림
MULTINOMIAL 다항 계수
N 값을 숫자로
NA #N/A 오류 넣기
NEGBINOM.DIST 음이항 분포
NEGBINOMDIST 음이항 분포 (이전 이름)
NETWORKDAYS 주말과 휴일을 뺀 근무일 수
NETWORKDAYS.INTL 근무일 수 (쉬는 요일 지정)
NOMINAL 실효 이율을 명목 이율로
NORM.DIST 정규 분포
NORM.INV 정규 분포의 역함수
NORM.S.DIST 표준 정규 분포
NORM.S.INV 표준 정규 분포의 역함수
NORMDIST 정규 분포 (이전 이름)
NORMINV 정규 분포의 역함수 (이전 이름)
NORMSDIST 표준 정규 분포 (이전 이름)
NORMSINV 표준 정규 분포의 역함수 (이전 이름)
NOT 참과 거짓 뒤집기
NOW 지금 날짜와 시각
NPER 상환이나 투자에 걸리는 기간 수
NPV 순현재 가치
NUMBERSTRING 숫자를 한글이나 한자로 읽기 (일백이십삼만)
NUMBERVALUE 구분 기호를 지정해 글자를 숫자로
OCT2BIN 8진수를 2진수로
OCT2DEC 8진수를 10진수로
OCT2HEX 8진수를 16진수로
ODD 가장 가까운 홀수로 올림
ODDFPRICE 첫 이자 기간이 다른 채권의 가격
ODDFYIELD 첫 이자 기간이 다른 채권의 수익률
ODDLPRICE 마지막 이자 기간이 다른 채권의 가격
ODDLYIELD 마지막 이자 기간이 다른 채권의 수익률
OFFSET 기준 셀에서 떨어진 범위
OR 조건이 하나라도 참이면 TRUE
PDURATION 목표 금액이 되기까지의 기간
PEARSON 피어슨 상관 계수
PERCENTILE 백분위수 (이전 이름)
PERCENTILE.EXC 백분위수 (0과 1 제외)
PERCENTILE.INC 백분위수 (0과 1 포함)
PERCENTRANK 백분율 순위 (이전 이름)
PERCENTRANK.EXC 백분율 순위 (0과 1 제외)
PERCENTRANK.INC 백분율 순위 (0과 1 포함)
PERMUT 순열의 수
PERMUTATIONA 중복 순열의 수
PHI 표준 정규 분포의 밀도
PI 원주율
PMT 대출 상환금 (기간마다 같은 금액)
POISSON 포아송 분포 (이전 이름)
POISSON.DIST 포아송 분포
POWER 거듭제곱
PPMT 대출 상환금 가운데 원금
PRICE 정기적으로 이자를 주는 채권의 가격 (액면 100당)
PRICEDISC 할인 채권의 가격 (액면 100당)
PRICEMAT 만기에 이자를 주는 채권의 가격 (액면 100당)
PROB 값이 두 한계 사이에 들 확률
PRODUCT 곱
PROPER 낱말의 첫 글자를 대문자로
PV 현재 가치
QUARTILE 사분위수 (이전 이름)
QUARTILE.EXC 사분위수 (0과 1 제외)
QUARTILE.INC 사분위수 (0과 1 포함)
QUOTIENT 나눗셈의 몫
RADIANS 도를 라디안으로
RAND 0 이상 1 미만의 난수
RANDARRAY 난수 배열
RANDBETWEEN 두 수 사이의 정수 난수
RANK 순위 (이전 이름)
RANK.AVG 순위 (같으면 평균 순위)
RANK.EQ 순위 (같으면 높은 순위)
RATE 기간 이율
RECEIVED 만기까지 투자한 채권에서 받을 금액
REDUCE LAMBDA로 값을 하나로 모으기
REPLACE 위치로 글자 바꾸기
REPLACEB 바이트 위치의 글자를 바꾸기
REPT 글자 되풀이하기
RIGHT 오른쪽부터 글자 가져오기
RIGHTB 오른쪽에서 바이트 수만큼 (한글은 2)
ROMAN 숫자를 로마 숫자로
ROUND 반올림
ROUNDDOWN 내림 (0 쪽으로)
ROUNDUP 올림 (0에서 먼 쪽으로)
ROW 행 번호
ROWS 범위의 행 수
RRI 목표 금액이 되는 기간당 성장률
RSQ 결정 계수 (R 제곱)
SCAN LAMBDA로 누적한 값을 모두 보이기
SEARCH 글자의 위치 (대소문자 무시, 와일드카드)
SEARCHB 글자의 바이트 위치 (대소문자 무시)
SEC 시컨트
SECH 쌍곡시컨트
SECOND 시각의 초
SEQUENCE 연속된 숫자 배열
SERIESSUM 거듭제곱 급수의 합
SHEET 시트 번호
SHEETS 시트 수
SIGN 부호 (1, 0, -1)
SIN 사인
SINGLE 같은 행이나 열의 값 하나만
SINH 쌍곡사인
SKEW 표본 왜도 (분포의 치우침)
SKEW.P 모집단 왜도 (분포의 치우침)
SLN 정액법 감가상각
SLOPE 회귀 직선의 기울기
SMALL k번째로 작은 값
SORT 정렬한 배열
SORTBY 다른 범위를 기준으로 정렬한 배열
SQRT 제곱근
SQRTPI 원주율을 곱한 값의 제곱근
STANDARDIZE 표준화한 z 점수
STDEV 표본 표준 편차 (이전 이름)
STDEV.P 모집단 표준 편차
STDEV.S 표본 표준 편차
STDEVA 글자는 0, TRUE는 1로 본 표본 표준 편차
STDEVP 모집단 표준 편차 (이전 이름)
STDEVPA 글자는 0, TRUE는 1로 본 모집단 표준 편차
STEYX 회귀 추정의 표준 오차
STRIP_UNIT 단위를 뗀 숫자
SUBSTITUTE 글자를 찾아 바꾸기
SUBTOTAL 보이는 행만 합계·평균 등 집계
SUM 합계
SUMIF 조건에 맞는 셀의 합계
SUMIFS 여러 조건에 모두 맞는 셀의 합계
SUMPRODUCT 배열끼리 곱한 값의 합계
SUMSQ 제곱의 합
SUMX2MY2 제곱의 차를 더한 값
SUMX2PY2 제곱의 합을 더한 값
SUMXMY2 차이를 제곱해 더한 값
SWITCH 값에 따라 다른 결과
SYD 연수 합계법 감가상각
T 글자이면 그대로, 아니면 빈 글자
T.DIST t 분포
T.DIST.2T t 분포 양쪽 확률
T.DIST.RT t 분포 오른쪽 확률
T.INV t 분포의 역함수
T.INV.2T t 분포 양쪽 확률의 역함수
T.TEST 두 집단의 평균이 같은지 t 검정
TAKE 앞뒤의 행이나 열만 가져오기
TAN 탄젠트
TANH 쌍곡탄젠트
TBILLEQ 국채의 채권 환산 수익률
TBILLPRICE 국채의 가격 (액면 100당)
TBILLYIELD 국채의 수익률
TDIST t 분포 확률 (이전 이름)
TEXT 표시 형식을 적용한 글자로
TEXTAFTER 구분 글자 뒤의 글자
TEXTBEFORE 구분 글자 앞의 글자
TEXTJOIN 구분 기호를 넣어 이어 붙이기
TEXTSPLIT 구분 기호로 글자 나누기
TIME 시·분·초로 시각 만들기
TIMEVALUE 글자로 된 시각을 시각으로
TINV t 분포 양쪽 확률의 역함수 (이전 이름)
TOCOL 배열을 한 열로
TODAY 오늘 날짜
TOROW 배열을 한 행으로
TRANSPOSE 행과 열 바꾸기
TREND 직선 추세로 예측한 값들
TRIM 앞뒤와 겹친 공백 지우기
TRIMMEAN 양 끝을 잘라 낸 평균 (절사 평균)
TRUE 논리값 참
TRUNC 소수 자리 버리기
TTEST 두 집단의 평균이 같은지 t 검정 (이전 이름)
TYPE 값 종류의 번호
UNICHAR 유니코드 번호에 해당하는 문자
UNICODE 첫 문자의 유니코드 번호
UNIQUE 중복을 뺀 값
UNIT 숫자에 단위 붙이기
UPPER 대문자로
VALUE 글자를 숫자로
VAR 표본 분산 (이전 이름)
VAR.P 모집단 분산
VAR.S 표본 분산
VARA 글자는 0, TRUE는 1로 본 표본 분산
VARP 모집단 분산 (이전 이름)
VARPA 글자는 0, TRUE는 1로 본 모집단 분산
VDB 두 시점 사이의 감가상각비 (이중 체감, 정액 전환)
VLOOKUP 첫 열에서 찾아 오른쪽 열의 값 가져오기
VSTACK 배열을 아래로 이어 붙이기
WEEKDAY 요일 번호
WEEKNUM 1년 중 몇째 주
WEIBULL 와이블 분포 (이전 이름)
WEIBULL.DIST 와이블 분포
WORKDAY 근무일 뒤의 날짜
WORKDAY.INTL 근무일 뒤의 날짜 (쉬는 요일 지정)
WRAPCOLS 목록을 여러 열로 나누기
WRAPROWS 목록을 여러 행으로 나누기
XIRR 날짜가 고르지 않은 현금 흐름의 내부 수익률
XLOOKUP 찾아서 다른 범위의 값 가져오기 (없을 때 값 지정)
XMATCH 값이 있는 위치 (찾는 방법 지정)
XNPV 날짜가 고르지 않은 현금 흐름의 순현재 가치
XOR 참이 홀수 개이면 TRUE
YEAR 날짜의 연도
YEARFRAC 두 날짜 사이의 연수 (소수)
YIELD 정기적으로 이자를 주는 채권의 수익률
YIELDDISC 할인 채권의 연 수익률
YIELDMAT 만기에 이자를 주는 채권의 연 수익률
Z.TEST 평균에 대한 z 검정의 p값
ZTEST 평균에 대한 z 검정의 p값 (이전 이름)
MMULT 행렬의 곱
MINVERSE 역행렬
MDETERM 행렬식
MUNIT 단위 행렬
MPOWER 행렬의 거듭제곱
MEXP 행렬 지수 함수
MTRACE 대각합
MRANK 행렬의 계수 (랭크)
MCOND 조건수
PINV 유사 역행렬
LINSOLVE 연립 일차 방정식 풀기
CHOLESKY 촐레스키 분해
QR.Q QR 분해의 직교 행렬
QR.R QR 분해의 삼각 행렬
SVD 특잇값
EIGEN 고윳값
EIGVEC 고유 벡터
MARKOV.STEADY 마르코프 연쇄의 정상 분포
MARKOV.DIST 마르코프 연쇄의 n단계 뒤 분포
MARKOV.ABSORB 마르코프 연쇄가 흡수되기까지의 평균 단계
LEONTIEF 투입 산출 분석의 총산출
ODE.SOLVE 미분 방정식의 시간별 풀이
ODE.FINAL 미분 방정식의 마지막 상태
ODE.EQUILIBRIUM 미분 방정식의 평형점과 안정성
PDE.HEAT 열·확산 방정식 풀이
PDE.WAVE 파동 방정식 풀이
MC.SIM 몬테카를로 시뮬레이션 요약 통계
MC.SAMPLES 몬테카를로 시뮬레이션 표본
MC.HIST 몬테카를로 시뮬레이션 히스토그램
MC.PI 난수로 구하는 원주율
MC.INTEGRATE 난수로 구하는 적분
RAND.DIST 분포를 따르는 난수
BROWNIAN 브라운 운동 경로
BS.PRICE 블랙숄즈 옵션 가격
BS.GREEKS 옵션 가격과 그릭스 (민감도)
BS.IV 옵션의 내재 변동성
BINOMIAL.PRICE 이항 모형 옵션 가격 (미국형 가능)
MC.OPTION 몬테카를로 옵션 가격
GBM.PATHS 주가 경로 시뮬레이션
VAR.PARAM 모수적 위험 가치 (VaR, CVaR)
VAR.MC 몬테카를로 위험 가치 (VaR, CVaR)
VAR.HIST 과거 손익으로 구하는 위험 가치 (VaR, CVaR)
FRONTIER 효율적 투자선
MAXSHARPE 샤프 지수가 가장 큰 포트폴리오
OPTIMIZE 함수를 최소나 최대로 만드는 값 (최적화)
ROOT 방정식의 해
SOLVE.SYSTEM 연립 비선형 방정식의 해
EQ.EVAL 글자로 쓴 식 계산하기
DERIV 수치 미분
D.SYMBOLIC 기호 미분 (식으로)
INTEGRATE 수치 적분
LP.SOLVE 선형 계획법
SENSITIVITY 변수별 민감도 (토네이도 표)
SENS.GRID 두 변수에 따른 결과 표 (반응 표면)
SOBOL 전역 민감도 지수
REGRESS 다중 회귀 분석
CURVEFIT 곡선 맞춤 (비선형 회귀)
DESCRIBE 기술 통계 요약
HISTOGRAM 히스토그램의 구간과 개수
CORRMAT 열끼리의 상관 행렬
COVMAT 열끼리의 공분산 행렬
TRUSS 트러스 구조의 부재력과 변위
ECON.ARIMA ARIMA 시계열 모형 추정과 예측
ECON.ADF ADF 단위근 검정
ECON.KPSS KPSS 정상성 검정
ECON.REGRESS_HC 이분산에 강한 표준 오차를 쓰는 회귀
ECON.REGRESS_CLUSTER 군집 표준 오차를 쓰는 회귀
ECON.PANEL_FE 패널 고정 효과 회귀
ECON.HPFILTER HP 필터로 추세와 순환 나누기
ECON.LAG 시계열을 앞뒤로 밀기 (시차)
ECON.DIFF 시계열 차분
ECON.ACF 자기 상관 함수
ECON.PACF 편자기 상관 함수
DB.LOOKUP 테이블에서 키로 값 찾기
DB.COUNT 테이블의 레코드 수
DB.SUM 테이블 열의 합계
DB.EXISTS 테이블에 키가 있는지
DB.UNIQUE_CHECK 키 열에 중복이나 빈 값이 없는지
DB.SQL 범위에 SQL 쿼리 실행
DB.CROSSTAB 크로스탭 (행과 열로 묶은 집계)
BI.GROWTH 이전 기간과 견준 증가율
BI.SHARE 전체에서 차지하는 비율
BI.KPI_STATUS 목표와 견준 KPI 상태
BI.FILTERED_SUM 슬라이서 선택에 맞는 합계
BI.FILTERED_AVG 슬라이서 선택에 맞는 평균
BI.FILTERED_COUNT 슬라이서 선택에 맞는 개수
STATA.RUN Stata 문법 명령 실행
MATLAB.EVAL MATLAB 문법 코드 실행";

// the packages are only linked into the Windows app
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_function_is_described_once() {
        let mut seen = BTreeSet::new();
        for (name, text) in lines() {
            assert!(seen.insert(name), "{name} is described twice");
            assert!(!text.trim().is_empty() && text.chars().count() <= 40, "{name}");
        }
        let registry = aegis_core::formula::registry::FunctionRegistry::with_providers([
            aegis_stem_fns::provider(),
            aegis_econ::provider(),
            aegis_db::provider(),
            aegis_bi::provider(),
            aegis_stata::provider(),
            aegis_matlab::provider(),
        ]);
        let missing: Vec<String> = registry.all_functions().iter().map(|f| f.name.to_string()).filter(|n| about(n).is_none()).collect();
        assert!(missing.is_empty(), "no Korean description: {missing:?}");
        for name in seen {
            assert!(registry.info(name).is_some(), "{name} does not exist");
        }
        assert_eq!(about("SUM"), Some("합계"));
    }
}
