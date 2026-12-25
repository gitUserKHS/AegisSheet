//! What the built-in functions take: how many arguments, and which words among them. An option that
//! is not known must not be passed over in silence, because the answer would be another one than MATLAB's.

use crate::tables;
use crate::value::MValue;
use std::collections::HashMap;
use std::sync::OnceLock;

/// (names, most arguments, where option words begin and which there are). Without the last part any
/// text is an ordinary argument.
type Rule = (&'static str, usize, Option<(usize, &'static str)>);

const RULES: &[Rule] = &[
    // ---- along a dimension ----
    ("sum prod mean average", 5, Some((1, "all omitnan includenan double default native"))),
    ("nansum nanmean", 2, Some((1, "all"))),
    ("median range rms", 3, Some((1, "all omitnan includenan"))),
    ("mode iqr geomean harmmean", 2, Some((1, "all"))),
    ("mad trimmean", 4, Some((1, "all"))),
    ("var std", 4, Some((1, "all omitnan includenan"))),
    ("skewness kurtosis", 3, Some((1, "all"))),
    ("max min", 5, Some((1, "all omitnan includenan linear"))),
    ("bounds", 3, Some((1, "all omitnan includenan"))),
    ("maxk mink", 3, Some((2, ""))),
    ("any all", 2, Some((1, "all"))),
    ("cumsum cumprod cummax cummin", 4, Some((1, "forward reverse omitnan includenan"))),
    ("diff", 3, Some((1, ""))),
    ("zscore", 3, Some((1, "all"))),
    ("normalize", 4, Some((1, "zscore norm range scale center medianiqr std robust mad first iqr mean median"))),
    ("rescale", 3, Some((0, ""))),
    ("vecnorm", 3, Some((1, "inf"))),
    ("movmean movsum movmax movmin movmedian movstd movvar movprod movmad", 8, Some((2, "omitnan includenan endpoints shrink discard fill"))),
    ("prctile quantile", 3, Some((2, "all"))),
    ("trapz cumtrapz", 2, Some((0, ""))),
    // ---- statistics ----
    ("corrcoef", 2, Some((0, ""))),
    ("corr", 6, Some((1, "type pearson spearman kendall rows all complete"))),
    ("cov", 3, Some((1, "includenan omitrows"))),
    ("histcounts", 8, Some((1, "normalization count probability percentage countdensity cumcount pdf cdf binwidth binlimits"))),
    ("histc nnz numunique", 2, Some((0, ""))),
    ("accumarray", 5, None),
    ("discretize", 4, Some((2, "categorical includededge left right"))),
    ("isoutlier rmoutliers", 4, Some((1, "median mean quartiles thresholdfactor"))),
    ("standardizeMissing", 2, None),
    ("rmmissing", 2, Some((1, ""))),
    ("fillmissing", 4, Some((2, ""))),
    ("ismissing", 2, None),
    // ---- order and sets ----
    ("sort", 3, Some((1, "ascend descend"))),
    ("sortrows topkrows", 3, Some((1, "ascend descend"))),
    ("issorted", 3, Some((1, "ascend descend strictascend strictdescend monotonic strictmonotonic rows"))),
    ("unique", 5, Some((1, "rows stable sorted first last"))),
    ("union intersect setdiff setxor", 4, Some((2, "rows stable sorted"))),
    ("ismember", 3, Some((2, "rows"))),
    ("find", 3, Some((1, "first last"))),
    // ---- numbers ----
    ("round", 3, Some((1, "significant decimals"))),
    (
        "sin cos tan sinh cosh tanh asin acos atan asinh acosh atanh sind cosd tand asind acosd atand deg2rad rad2deg exp expm1 log log2 log10 log1p sqrt \
         realsqrt cbrt pow2 nextpow2 abs angle arg real imag conj sign floor ceil fix factorial primes isprime gamma gammaln erf erfc isnan isinf isfinite not \
         uminus uplus double logical single int8 int16 int32 int64 uint8 uint16 uint32 uint64 factor",
        1,
        None,
    ),
    ("mod rem atan2 hypot nthroot gcd lcm nchoosek xor complex beta betaln bitand bitor bitxor bitshift", 2, Some((0, ""))),
    ("plus minus times rdivide ldivide power mtimes mrdivide mldivide mpower eq ne lt le gt ge and or", 2, None),
    ("idivide", 3, Some((2, "fix floor ceil round"))),
    ("gammainc", 3, Some((2, "lower upper"))),
    ("betainc", 4, Some((3, "lower upper"))),
    ("normcdf unifcdf fcdf binocdf", 4, Some((1, "upper"))),
    ("tcdf chi2cdf expcdf poisscdf", 3, Some((1, "upper"))),
    ("normpdf norminv unifpdf finv binopdf", 3, Some((0, ""))),
    ("tpdf tinv chi2pdf chi2inv exppdf expinv poisspdf", 2, Some((0, ""))),
    ("linspace logspace colon", 3, Some((0, ""))),
    // ---- matrices ----
    ("inv det trace expm eig null cond lu roots poly magic hilb invhilb vander compan nonzeros", 1, Some((0, ""))),
    ("pinv rank kron dot triu tril diag rot90 linsolve lscov hankel toeplitz fft ifft polyder deconv", 2, Some((0, ""))),
    ("cross polyfit filter", 3, Some((0, ""))),
    ("chol", 2, Some((1, "upper lower"))),
    ("svd qr", 2, Some((1, "econ 0"))),
    ("issymmetric", 2, Some((1, "skew nonskew"))),
    ("norm", 2, Some((1, "fro inf"))),
    ("conv", 3, Some((2, "full same valid"))),
    ("polyval", 4, Some((0, ""))),
    ("polyint", 2, Some((0, ""))),
    ("pchip spline", 3, Some((0, ""))),
    ("circshift", 3, None),
    ("flip permute ipermute", 2, None),
    ("fliplr flipud squeeze transpose ctranspose numel length isempty ndims rows columns isscalar isvector isrow iscolumn ismatrix issquare class", 1, None),
    ("height width table2array istable cell2mat num2cell struct2cell", 1, None),
    ("head tail", 2, None),
    ("bsxfun", 3, None),
    // ---- text ----
    ("strrep replace insertBefore insertAfter extractBetween strncmp strncmpi strip", 3, None),
    ("strjoin join strcmp strcmpi strfind erase num2str extractBefore extractAfter dec2bin dec2hex base2dec strjust strtok datestr", 2, None),
    ("strtrim deblank upper lower strlength str2double str2num int2str reverse splitlines blanks bin2dec hex2dec cellstr newline", 1, None),
    ("strsplit split", 4, Some((2, "collapsedelimiters"))),
    ("contains startsWith endsWith count", 4, Some((2, "ignorecase"))),
    ("regexprep", 5, Some((3, "once ignorecase matchcase"))),
    ("dec2base", 3, None),
    ("pad", 4, None),
    // ---- dates and money ----
    ("year hour minute second quarter ymd hms isweekend isnat timeofday yyyymmdd exceltime posixtime weekday datevec", 1, None),
    ("month", 2, Some((1, "monthofyear name shortname"))),
    ("day", 2, Some((1, "dayofmonth dayofweek dayofyear name shortname"))),
    ("week", 2, Some((1, "weekofyear weekofmonth"))),
    ("dateshift", 4, Some((3, "current next previous"))),
    ("isbetween", 4, Some((3, "closed open openleft openright closedleft closedright"))),
    ("eomday daysact", 2, None),
    ("irr pvvar fvvar", 2, Some((1, ""))),
    ("datenum", 6, None),
    ("duration xirr", 4, None),
    ("pvfix fvfix payper amortize", 5, Some((0, ""))),
    ("blsprice", 6, Some((0, ""))),
    // ---- functions of functions ----
    ("fzero fminsearch", 3, Some((1, ""))),
    ("fminbnd quad quadl", 4, None),
    ("integral quadgk", 7, Some((3, "reltol abstol"))),
    ("integral2 dblquad", 9, Some((5, "reltol abstol method auto tiled iterated"))),
    ("integral3 triplequad", 11, Some((7, "reltol abstol method auto tiled iterated"))),
];

/// Refuses arguments `name` has no use for.
pub fn check(name: &str, args: &[MValue]) -> Result<(), String> {
    static BY_NAME: OnceLock<HashMap<&str, &Rule>> = OnceLock::new();
    let by_name = BY_NAME.get_or_init(|| RULES.iter().flat_map(|r| r.0.split_ascii_whitespace().map(move |n| (n, r))).collect());
    let Some((_, most, words)) = by_name.get(name) else { return Ok(()) };
    // datenum(text, format), but datenum(2026, 1, 1)
    if name == "datenum" && !args.first().is_some_and(|a| a.is_text() || matches!(a, MValue::Cell(_))) && args.iter().any(MValue::is_text) {
        return Err("datenum: a format goes with dates in text".into());
    }
    // the functions of tables have other options, see `tables`
    if args.iter().any(tables::is_table) && matches!(name, "sortrows" | "unique" | "ismissing" | "rmmissing" | "join" | "topkrows") {
        return Ok(());
    }
    if let Some((from, words)) = words {
        for a in args.iter().skip(*from).filter(|a| a.is_text() && !a.is_empty()) {
            let word = a.to_text()?.to_ascii_lowercase();
            if !words.split_ascii_whitespace().any(|w| w == word) {
                return Err(if words.is_empty() {
                    format!("{name}: text is not expected here ('{word}')")
                } else {
                    format!("{name}: unknown or unsupported option '{word}' (here: {})", words.replace(' ', ", "))
                });
            }
        }
    }
    if args.len() > *most {
        return Err(format!("too many input arguments: {name} takes {most} here, not {}", args.len()));
    }
    Ok(())
}
