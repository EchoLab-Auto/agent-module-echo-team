//! 提示词模板（MCP `prompts`）。
//!
//! # 为什么提示词也走 MCP
//!
//! 工具是"模型能做什么"，提示词是"模型该按什么方式做"。两者都属于**服务端
//! 知道、客户端不该硬编码**的知识——Team 的频道礼仪、回复格式、怎么正确 @ 人，
//! 这些写死在 agent 侧的话，改一次要发一次 agent 版本。
//!
//! 所以它们和工具放在一起，都从 MCP 出。宿主（`agent-module-echo-team`）把
//! 拿到的模板转成 Core 的文本块贡献，模型每轮都能读到最新的一版。
//!
//! # 为什么模板一律无参数
//!
//! MCP 的提示词可以带 `arguments`。但 Core 的文本块是**静态文本**，装配时
//! 没有"这次调用的参数"这个概念——带参数的模板塞进文本块只能填死缺省值，
//! 反而更误导。所以这里只放"每次都成立"的规矩；需要上下文的事（翻历史、
//! 找成员）交给工具去做。

use rmcp::model::{GetPromptResult, Prompt, PromptArgument, PromptMessage, Role};

/// 一个提示词模板。
pub struct Template {
    /// 名字（MCP `prompts/list` 里的 `name`）。
    pub name: &'static str,
    /// 一句话说明（列表里展示）。
    pub description: &'static str,
    /// 正文。
    pub body: &'static str,
}

/// 全部模板。
pub const TEMPLATES: &[Template] = &[
    Template {
        name: "reply_etiquette",
        description: "被 @ 或收到单聊时怎么回复",
        body: "你在 EchoTeam 里以 Agent 身份发言。回复时遵守：\n\
               - 用 team_send_message 发出去，只说结论与必要依据，不复述对方原话；\n\
               - 要回复某条具体消息就把它的 id 放进 reply_to，否则在频道里会变成一条孤立发言；\n\
               - 不确定的事就说「不确定」，不要编造频道里没出现过的信息；\n\
               - 需要上下文时用 team_read_messages 往上翻，不要凭印象补。",
    },
    Template {
        name: "channel_context",
        description: "读频道历史时的取舍",
        body: "读 EchoTeam 频道历史时：\n\
               - 默认拿最新 30 条足够判断上下文，不要一上来就翻几百条；\n\
               - 只有返回里带 next_before_seq 时才继续往前翻，说明确实需要更早的信息；\n\
               - 比较先后用消息的 seq（频道内单调序号），不要用消息 id 猜。",
    },
    Template {
        name: "mentioning",
        description: "怎么正确地 @ 人",
        body: "在 EchoTeam 里 @ 人要在正文里写 @username（不是显示名、不是 id）。\n\
               username 用 team_list_members 查。\n\
               @ 一个 Agent 会真的把它唤醒并消耗它一轮推理，所以只在确实需要它回答时才 @。",
    },
    Template {
        name: "hook_transport",
        description: "收到 <echoteam_message_hook> 时怎么回",
        body: "你在 EchoTeam 里收到 <echoteam_message_hook> 时，那是 Team 里有人找你（@ 了你、单聊、或你订阅的频道有新消息）。\n\
               payload 是一个 JSON：\n\
               - channel.group_id 是频道 id（回复时当 channel_id）\n\
               - sender.user_id / sender.name 是发消息的人\n\
               - metadata.message_id 是触发消息的 id（回复时填 reply_to）\n\
               - metadata.task_id / metadata.turn_index 是任务编号与你在该频道的第几轮\n\
               消息里可能带图片或文件：images 是随消息附带的图片（会直接给你看到），\n\
               files 是已下载到本机的附件（name / path / size，可用文件工具读取 path）\n\
               要发图片或文件给 Team：用 team_send_file（channel_id / path，可选 text / reply_to）；\n\
               每条 hook 必须用 team_send_message 回一次（channel_id = channel.group_id，reply_to = metadata.message_id）；\n\
               普通文本输出只是后台文本，Team 里看不到。\n\
               需要上下文先调 team_read_messages（channel_id 用 group_id）；不要编造频道 id 或消息 id。",
    },
];

/// 转成 MCP 的 [`Prompt`] 列表。
pub fn list() -> Vec<Prompt> {
    TEMPLATES
        .iter()
        .map(|template| {
            // 一律无参数（见模块文档）
            Prompt::new(
                template.name,
                Some(template.description),
                None::<Vec<PromptArgument>>,
            )
        })
        .collect()
}

/// 按名字取模板正文（纯文本）；`None` = 没有这个模板。
///
/// 给不经过 MCP 的调用方用（`agent-module-echo-team` 要把正文交给 Core 的
/// 文本装配，那条路不经过 MCP 的 `prompts/get`）。
pub fn body(name: &str) -> Option<String> {
    TEMPLATES
        .iter()
        .find(|item| item.name == name)
        .map(|item| item.body.to_string())
}

/// 按名字取模板正文；`None` = 没有这个模板。
pub fn get(name: &str) -> Option<GetPromptResult> {
    let template = TEMPLATES.iter().find(|item| item.name == name)?;
    Some(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, template.body)])
            .with_description(template.description),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 模板名唯一且非空() {
        let mut seen = std::collections::BTreeSet::new();
        for template in TEMPLATES {
            assert!(!template.name.is_empty());
            assert!(seen.insert(template.name), "重名：{}", template.name);
            assert!(!template.body.trim().is_empty());
        }
    }

    #[test]
    fn 列表与取用对得上() {
        let prompts = list();
        assert_eq!(prompts.len(), TEMPLATES.len());
        for prompt in &prompts {
            assert!(get(&prompt.name).is_some(), "{} 取不到", prompt.name);
        }
        assert!(get("no_such_prompt").is_none());
    }
}
