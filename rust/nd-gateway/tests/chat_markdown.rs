//! The AI Chat page draws answers with the Workbench Markdown: its page loads the renderer scripts (in order, before the chat code) and the shared table/chart styles,
//! the Workbench page loads the same styles, and every file is served.
mod common;
use axum::http::StatusCode;

fn pos(page: &str, needle: &str) -> usize { page.find(needle).unwrap_or_else(|| panic!("the page loads {needle}")) }

#[tokio::test]
async fn the_chat_page_loads_the_markdown_renderer_the_table_toolbar_and_the_styles() {
    let t = common::start("chat_md").await;
    let (s, _, chat) = common::send(&t.app, "GET", "/ai", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    let order = ["/static/js/workbench-chart.js", "/static/js/workbench-markdown.js", "/static/js/workbench-viz.js", "/static/js/ai-chat-md.js", "/static/js/ai-chat-core.js"];
    for w in order.windows(2) { assert!(pos(&chat, w[0]) < pos(&chat, w[1]), "{} before {}", w[0], w[1]); }
    assert!(chat.contains("/static/css/md-viz.css"), "the table and chart styles");
    // the Workbench keeps the same styles (they moved out of workbench.css into the shared file)
    let (s, _, wb) = common::send(&t.app, "GET", "/workbench", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(wb.contains("/static/css/md-viz.css") && wb.contains("/static/css/workbench.css"));
    // every file is served
    for p in ["/static/js/ai-chat-md.js", "/static/js/workbench-markdown.js", "/static/js/workbench-chart.js", "/static/js/workbench-viz.js", "/static/css/md-viz.css"] {
        let (s, _, body) = common::send(&t.app, "GET", p, &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        assert!(!body.is_empty(), "{p}");
    }
    let (_, _, css) = common::send(&t.app, "GET", "/static/css/md-viz.css", &t.gm, None, &[]).await;
    assert!(css.contains(".wb-tbl") && css.contains(".wb-chart-svg") && css.contains(".ai-bubble"), "table, chart and chat-bubble rules");
    let (_, _, wbcss) = common::send(&t.app, "GET", "/static/css/workbench.css", &t.gm, None, &[]).await;
    assert!(!wbcss.contains(".wb-tbl,"), "defined once, in md-viz.css");
}
