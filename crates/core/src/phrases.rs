use std::collections::HashSet;

use crate::curriculum::UnitKeyExpression;
use crate::dictation::normalize_tokens;
use crate::lexicon::lemmatize_candidates;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedPhrase {
    pub phrase: String,
    pub meaning_zh: String,
    pub note: Option<String>,
    pub from_unit: bool,
}

/// Curated high-frequency English phrasal verbs, daily/travel expressions,
/// workplace collocations, and academic connectors.
const BUILTIN_PHRASES: &[(&str, &str, &str)] = &[
    ("pay by card", "刷卡付款", "现金用 in cash"),
    ("in cash", "用现金支付", "与 pay by card 相对"),
    ("turn left", "向左转", "指路高频搭配"),
    ("turn right", "向右转", "指路高频搭配"),
    ("on foot", "步行", "表示出行方式"),
    ("excuse me", "打扰一下；劳驾", "礼貌引起注意或借过"),
    ("here you go", "给您；拿好", "递物品时最自然口语"),
    ("book a room", "预订房间", "book 在此作动词"),
    (
        "check in",
        "办理入住 / 登机 / 签到",
        "常搭配 at the front desk",
    ),
    ("check out", "退房；查看；结账", "酒店/商店/代码审查通用"),
    ("wake up", "醒来", "强调恢复清醒"),
    ("get up", "起床", "强调离开床"),
    ("work out", "锻炼；解决；算出", "一词多义高频短语动词"),
    ("due to", "由于；因为", "后接名词或名词短语"),
    (
        "works for me",
        "对我很合适；没问题",
        "约时间/方案确认高频句",
    ),
    ("look forward to", "期待……", "后接名词或动名词 -ing"),
    ("figure out", "弄清楚；想明白", "解决具体问题时常用"),
    ("make sense", "讲得通；有道理", "口语赞同/理解高频表达"),
    ("in charge of", "负责；掌管", "描述职责范围"),
    ("deal with", "处理；应对", "可接问题/客户/情绪"),
    ("depend on", "取决于；依赖", "表达条件依赖"),
    ("take care of", "照顾；处理妥当", "日常与职场通用"),
    ("catch up", "赶上；叙旧；同步进度", "catch up on / with"),
    ("carry out", "执行；开展", "如 carry out a test / plan"),
    ("come up with", "想出；提出", "常搭配 idea / solution"),
    ("end up", "最终落得；结果成为", "后接动名词或形容词"),
    ("give up", "放弃", "后接名词或动名词 -ing"),
    ("get along", "相处融洽", "get along with sb."),
    ("point out", "指出；点明", "评审或讨论常用"),
    (
        "set up",
        "建立；配置；安排",
        "如 set up a meeting / environment",
    ),
    ("in advance", "提前；预先", "预约/通知高频搭配"),
    ("as soon as", "一……就……", "引导时间状语从句"),
    ("by the way", "顺便说一下", "转换话题口语衔接"),
    ("for example", "例如", "举例最常用衔接词"),
    ("for instance", "例如；比方说", "比 for example 略正式"),
    ("on one hand", "一方面", "常与 on the other hand 配对"),
    ("on the other hand", "另一方面", "引出对比角度"),
    ("as a result", "结果；因此", "引出因果结果"),
    ("in terms of", "就……而言；在……方面", "切换评估维度"),
    ("in my opinion", "在我看来", "注意介词用 in 而非 from"),
    ("rather than", "而不是；与其……不如", "强调取舍对比"),
    ("at least", "至少；起码", "给出下限估计"),
    ("at the same time", "与此同时", "并列或轻微转折"),
    ("make sure", "确保；务必核实", "后接 that 从句"),
    ("no matter", "无论；不管", "no matter what/how/when"),
    ("run out of", "用光；耗尽", "后接时间/电量/材料"),
    (
        "take advantage of",
        "充分利用；抓住……优势",
        "表达善用资源或机会",
    ),
    ("bring up", "提出（话题）；抚养", "会议讨论中常用"),
    ("break down", "拆解；故障；情绪崩溃", "break down a task"),
    ("cut down", "削减；减少", "cut down on sugar / cost"),
    ("look into", "调查；深入研究", "职场排查问题常用"),
    ("put off", "推迟；拖延", "后接名词或动名词 -ing"),
    ("turn out", "结果证明；原来是", "turn out to be..."),
    ("stand out", "脱颖而出；显眼", "描述亮点或差异"),
    ("follow up", "跟进；后续处理", "follow up with an email"),
    ("wrap up", "收尾；总结结束", "会议结尾高频词"),
    ("narrow down", "缩小（范围）", "排查或决策常用"),
    ("keep track of", "持续跟踪；记录", "进度/开支/单词管理"),
    ("lead to", "导致；引发", "因果论证高频动词短语"),
    ("instead of", "代替；而不是", "后接名词或动名词 -ing"),
    ("even though", "即使；尽管", "引导让步状语从句"),
    ("long term", "长期的；从长远来看", "常作定语 long-term"),
    ("spaced repetition", "间隔重复", "记忆科学与 FSRS 核心概念"),
    ("top priority", "最高优先级", "站会与项目对齐常用"),
    ("trade off", "权衡取舍", "也可作名词 tradeoff"),
    ("on time", "准时（按时刻表）", "不迟到"),
    ("in time", "及时（赶在截止前）", "还有余地补救"),
    ("right away", "立刻；马上", "回应请求常用"),
    ("so far", "到目前为止", "常配合现在完成时"),
    ("get used to", "逐渐习惯于……", "后接名词或动名词 -ing"),
    (
        "used to",
        "过去常常；习惯于",
        "注意区分 used to do 与 be used to doing",
    ),
    ("be able to", "能够；可以", "可灵活用于各种时态"),
    ("in general", "总体而言；一般来说", "归纳概括衔接词"),
    ("in particular", "尤其；特别地", "聚焦重点"),
    ("in addition", "此外；另外", "递进补充论点"),
    ("as well as", "以及；和……一样", "连接并列成分"),
    ("according to", "根据；按照", "引用来源或规则"),
    ("based on", "基于；以……为基础", "阐明依据"),
    ("focus on", "专注于；聚焦于", "目标聚焦搭配"),
    ("rely on", "依赖；依靠", "表达信任或依赖"),
    ("stick to", "坚持；恪守", "stick to a habit / plan"),
    ("go through", "经历；仔细过一遍", "审查文档/流程常用"),
    ("fill out", "填写（表格）", "如 fill out a form"),
    ("pick up", "接人；顺便买；学会", "口语万能短语动词"),
    ("drop off", "放下；送到；下降", "如 drop off luggage"),
    ("sign up", "注册；报名", "sign up for a course"),
    ("find out", "查明；发现", "强调查证结果"),
    ("reach out", "主动联系；伸手", "商务沟通高频短语"),
    ("pay attention to", "注意；留意", "后接名词或动名词"),
    (
        "have a discussion",
        "进行讨论",
        "比中式 make a discuss 地道",
    ),
    ("make a decision", "做出决定", "固定动宾搭配"),
    ("take notes", "做笔记", "课堂/会议高频"),
    ("a glass of", "一杯（水/果汁）", "不可数液体量化搭配"),
    ("at the corner", "在拐角处", "指路定位搭配"),
    (
        "straight down",
        "沿着……直走",
        "如 straight down this street",
    ),
    ("what time", "几点；什么时候", "询问具体时刻"),
    ("would like", "想要（礼貌表达）", "比 want 更礼貌自然"),
    ("no problem", "没问题；不客气", "日常回应通用"),
    ("thank you for", "因……而感谢你", "后接名词或动名词 -ing"),
    ("sound great", "听起来很棒", "赞同提议高频口语"),
    ("next week", "下周", "时间状语搭配"),
    ("last night", "昨晚", "搭配一般过去时"),
    ("on the way", "在路上；顺路", "出行/通勤常用"),
    ("in the middle", "在中间", "位置描述"),
    ("at first", "起初；一开始", "常与 later 对比"),
    ("in fact", "事实上；其实", "补充或纠正预期"),
    ("of course", "当然", "爽快回应"),
    ("feel free to", "请随时……", "礼貌邀请对方提问或联系"),
];

fn token_stems(tok: &str) -> Vec<String> {
    let mut out = vec![tok.to_owned()];
    for cand in lemmatize_candidates(tok) {
        if !out.contains(&cand) {
            out.push(cand);
        }
    }
    out
}

fn stems_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.iter().any(|y| x == y))
}

fn clean_unit_phrase(raw: &str) -> String {
    raw.replace("...", " ")
        .replace('…', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Detects up to 3 multi-word phrases or collocations in `sentence` that include `clicked_word`.
/// Prioritizes the active unit's `key_vocab` expressions first, then longer built-in collocations.
pub fn detect_phrases_at_token(
    sentence: &str,
    clicked_word: &str,
    unit_expressions: &[UnitKeyExpression],
) -> Vec<DetectedPhrase> {
    let clicked_tokens = normalize_tokens(clicked_word);
    let Some(clicked_norm) = clicked_tokens.first() else {
        return Vec::new();
    };
    let clicked_stems = token_stems(clicked_norm);

    let sent_tokens = normalize_tokens(sentence);
    if sent_tokens.len() < 2 {
        return Vec::new();
    }
    let sent_stems: Vec<Vec<String>> = sent_tokens.iter().map(|t| token_stems(t)).collect();

    let mut matches: Vec<(bool, usize, DetectedPhrase)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut check_candidate =
        |display_phrase: String, meaning_zh: String, note: Option<String>, from_unit: bool| {
            let p_tokens = normalize_tokens(&display_phrase);
            if p_tokens.len() < 2 || p_tokens.len() > sent_tokens.len() {
                return;
            }
            let dedup_key = p_tokens.join(" ");
            if seen.contains(&dedup_key) {
                return;
            }
            let p_stems: Vec<Vec<String>> = p_tokens.iter().map(|t| token_stems(t)).collect();

            let mut matched = false;
            for start in 0..=(sent_tokens.len() - p_tokens.len()) {
                let end = start + p_tokens.len();
                let slice_ok = (0..p_tokens.len()).all(|i| {
                    sent_tokens[start + i] == p_tokens[i]
                        || stems_overlap(&sent_stems[start + i], &p_stems[i])
                });
                if !slice_ok {
                    continue;
                }
                let contains_clicked = (start..end).any(|idx| {
                    sent_tokens[idx] == *clicked_norm
                        || stems_overlap(&sent_stems[idx], &clicked_stems)
                });
                if contains_clicked {
                    matched = true;
                    break;
                }
            }

            if matched {
                seen.insert(dedup_key);
                matches.push((
                    from_unit,
                    p_tokens.len(),
                    DetectedPhrase {
                        phrase: display_phrase,
                        meaning_zh,
                        note,
                        from_unit,
                    },
                ));
            }
        };

    for expr in unit_expressions {
        let cleaned = clean_unit_phrase(&expr.phrase);
        if cleaned.is_empty() {
            continue;
        }
        check_candidate(cleaned, expr.meaning.clone(), expr.note.clone(), true);
    }

    for &(phrase, meaning, note) in BUILTIN_PHRASES {
        check_candidate(
            phrase.to_owned(),
            meaning.to_owned(),
            (!note.is_empty()).then(|| note.to_owned()),
            false,
        );
    }

    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    matches.into_iter().take(3).map(|(_, _, p)| p).collect()
}

/// Searches unit key expressions and built-in collocations for an arbitrary English word or phrase.
/// Ranks exact matches first, then sub-phrases contained in the query, then phrases containing the query.
pub fn search_phrases(
    query: &str,
    unit_expressions: &[UnitKeyExpression],
    limit: usize,
) -> Vec<DetectedPhrase> {
    if limit == 0 {
        return Vec::new();
    }
    let q_tokens = normalize_tokens(query);
    if q_tokens.is_empty() {
        return Vec::new();
    }
    let q_stems: Vec<Vec<String>> = q_tokens.iter().map(|t| token_stems(t)).collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut ranked: Vec<(u8, bool, usize, String, DetectedPhrase)> = Vec::new();

    let mut consider =
        |display_phrase: String, meaning_zh: String, note: Option<String>, from_unit: bool| {
            let p_tokens = normalize_tokens(&display_phrase);
            if p_tokens.is_empty() {
                return;
            }
            let dedup_key = p_tokens.join(" ");
            if seen.contains(&dedup_key) {
                return;
            }
            let p_stems: Vec<Vec<String>> = p_tokens.iter().map(|t| token_stems(t)).collect();
            let token_match = |pi: usize, qi: usize| -> bool {
                p_tokens[pi] == q_tokens[qi] || stems_overlap(&p_stems[pi], &q_stems[qi])
            };

            let tier = if p_tokens.len() == q_tokens.len()
                && (0..p_tokens.len()).all(|i| token_match(i, i))
            {
                Some(0u8)
            } else if q_tokens.len() > p_tokens.len()
                && p_tokens.len() >= 2
                && (0..=(q_tokens.len() - p_tokens.len()))
                    .any(|start| (0..p_tokens.len()).all(|i| token_match(i, start + i)))
            {
                Some(1u8)
            } else if p_tokens.len() >= q_tokens.len()
                && (0..=(p_tokens.len() - q_tokens.len()))
                    .any(|start| (0..q_tokens.len()).all(|i| token_match(start + i, i)))
            {
                Some(2u8)
            } else {
                None
            };

            if let Some(t) = tier {
                seen.insert(dedup_key.clone());
                ranked.push((
                    t,
                    !from_unit,
                    p_tokens.len(),
                    dedup_key,
                    DetectedPhrase {
                        phrase: display_phrase,
                        meaning_zh,
                        note,
                        from_unit,
                    },
                ));
            }
        };

    for expr in unit_expressions {
        let cleaned = clean_unit_phrase(&expr.phrase);
        if !cleaned.is_empty() {
            consider(cleaned, expr.meaning.clone(), expr.note.clone(), true);
        }
    }

    for &(phrase, meaning, note) in BUILTIN_PHRASES {
        consider(
            phrase.to_owned(),
            meaning.to_owned(),
            (!note.is_empty()).then(|| note.to_owned()),
            false,
        );
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, _, _, p)| p)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_exact_and_inflected_phrases_and_prioritizes_unit_expressions() {
        let unit_exprs = vec![UnitKeyExpression {
            lemma: "pay".to_owned(),
            phrase: "pay by card".to_owned(),
            meaning: "刷卡付款（本课）".to_owned(),
            note: Some("现金用 in cash".to_owned()),
        }];

        let hits =
            detect_phrases_at_token("No, thank you. Can I pay by card?", "card", &unit_exprs);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].phrase, "pay by card");
        assert!(hits[0].from_unit);
        assert_eq!(hits[0].meaning_zh, "刷卡付款（本课）");

        let inflected = detect_phrases_at_token(
            "She paid by card and turned left at the corner.",
            "turned",
            &[],
        );
        assert!(inflected.iter().any(|p| p.phrase == "turn left"));

        let none = detect_phrases_at_token("Hello world.", "world", &[]);
        assert!(none.is_empty());
    }

    #[test]
    fn search_phrases_ranks_exact_inflected_and_collocations_with_unit_priority() {
        let unit_exprs = vec![UnitKeyExpression {
            lemma: "pay".to_owned(),
            phrase: "pay by card".to_owned(),
            meaning: "刷卡付款（本课）".to_owned(),
            note: Some("现金用 in cash".to_owned()),
        }];

        let exact = search_phrases("pay by card", &unit_exprs, 5);
        assert!(!exact.is_empty());
        assert_eq!(exact[0].phrase, "pay by card");
        assert!(exact[0].from_unit);
        assert_eq!(exact[0].meaning_zh, "刷卡付款（本课）");

        let inflected = search_phrases("paid by card", &unit_exprs, 5);
        assert!(!inflected.is_empty());
        assert_eq!(inflected[0].phrase, "pay by card");

        let single = search_phrases("forward", &[], 5);
        assert!(single.iter().any(|p| p.phrase == "look forward to"));

        assert!(search_phrases("   ", &unit_exprs, 5).is_empty());
        assert!(search_phrases("pay", &unit_exprs, 0).is_empty());
    }
}
