//! 进程内 MCP 的接线验证。
//!
//! 这里不测业务（那些在 `echoteam-mcp` 那边有 e2e），只测**接线**：
//! duplex 管道 + 服务端任务 + 客户端握手能不能跑通，以及"Team 连不上"时
//! 模块是否仍然可用（工具表照旧、调用给明确原因）。
//!
//! 第二条尤其重要：如果握手依赖 Team 在线，那么用户第一次装模块、还没填
//! 令牌时就会看到"工具全都不见了"——那是这套设计最该避免的失败形态。

use agent_module_echo_team::config::Settings;
use agent_module_echo_team::McpHost;

/// 一个连不上的地址 + 一个形似令牌的字符串。
fn offline_settings() -> Settings {
    Settings {
        url: "ws://127.0.0.1:9/ws/agent".to_string(),
        token: "atk_integration_test".to_string(),
        ..Settings::default()
    }
}

#[tokio::test]
async fn 连不上_team_也能完成_mcp_握手并拿到工具表() {
    let host = McpHost::start(offline_settings()).await;
    let session = host
        .session()
        .await
        .expect("MCP 握手不该依赖 Team 在线（工具表是静态的）");

    let names: Vec<String> = session.tools.iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names.len(), 6, "应有六个工具，实际 {names:?}");
    for expected in [
        "team_whoami",
        "team_list_channels",
        "team_list_members",
        "team_read_messages",
        "team_send_message",
        "team_wait_events",
    ] {
        assert!(names.iter().any(|n| n == expected), "缺工具 {expected}");
    }

    // 提示词同样在握手期就能拿到（它们是常量，不依赖网络）
    let prompts: Vec<String> = session.prompts.iter().map(|p| p.name.clone()).collect();
    assert!(prompts.contains(&"reply_etiquette".to_string()), "{prompts:?}");
}

#[tokio::test]
async fn 连不上时调用工具给的是人话而不是挂住() {
    let host = McpHost::start(offline_settings()).await;
    let session = host.session().await.expect("会话应在");

    let result = session
        .call_tool("team_whoami", None)
        .await
        .expect("MCP 调用本身应成功返回（业务错误走 is_error）");
    assert_eq!(result.is_error, Some(true), "Team 不在线时应该是工具错误");

    let text: String = result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("连接") || text.contains("连上"),
        "错误文案应说明是连接问题，实际：{text}"
    );
}

#[tokio::test]
async fn 换设置会整代重建会话() {
    let host = McpHost::start(offline_settings()).await;
    let first = host.session().await.expect("第一代会话");

    let mut next = offline_settings();
    next.url = "ws://127.0.0.1:10/ws/agent".to_string();
    let (tools, prompts) = host.apply(next).await.expect("重建应成功（握手不依赖网络）");

    assert_eq!(tools, 6);
    assert!(prompts >= 3);
    let second = host.session().await.expect("第二代会话");
    // 不是同一代：旧会话在重建时被显式放掉
    assert!(!std::sync::Arc::ptr_eq(&first, &second));

    assert_eq!(host.settings().await.url, "ws://127.0.0.1:10/ws/agent");
}

#[tokio::test]
async fn 没有令牌时不建会话并说明原因() {
    let mut settings = offline_settings();
    settings.token.clear();
    let host = McpHost::start(settings).await;
    assert!(host.session().await.is_none(), "缺令牌不该建会话");
    assert_eq!(
        host.settings().await.missing(),
        Some("还没填 Agent 令牌")
    );
}
