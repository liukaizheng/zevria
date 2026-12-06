//! Canonical literal names shared by policy and tool registration.
pub const COMMAND_TOOL_NAME: &str = "command";
pub const COMMAND_STATUS_TOOL_NAME: &str = "command_status";
pub const COMMAND_TERMINATE_TOOL_NAME: &str = "command_terminate";
pub const COMMAND_JOB_TOOL_NAMES: [&str; 2] =
    [COMMAND_STATUS_TOOL_NAME, COMMAND_TERMINATE_TOOL_NAME];
pub const EDIT_TOOL_NAME: &str = "edit";
pub const WRITE_TOOL_NAME: &str = "write";
pub const DELETE_TOOL_NAME: &str = "delete";
pub const READ_IMAGE_TOOL_NAME: &str = "read_image";
pub const WEB_SEARCH_TOOL_NAME: &str = "web_search";
pub const SKILL_TOOL_NAME: &str = "skill";
pub const SKILL_READ_TOOL_NAME: &str = "skill_read";
pub const SKILL_TOOL_NAMES: [&str; 2] = [SKILL_TOOL_NAME, SKILL_READ_TOOL_NAME];
pub const MCP_LIST_RESOURCES_TOOL_NAME: &str = "mcp_list_resources";
pub const MCP_READ_RESOURCE_TOOL_NAME: &str = "mcp_read_resource";
pub const MCP_RESOURCE_TOOL_NAMES: [&str; 2] =
    [MCP_LIST_RESOURCES_TOOL_NAME, MCP_READ_RESOURCE_TOOL_NAME];
pub const QUESTION_TOOL_NAME: &str = "question";
pub const LAUNCH_SUBTASKS_TOOL_NAME: &str = "launch_subtasks";
pub const TASK_TOOL_NAME: &str = "task";
pub const CREATE_PLAN_TOOL_NAME: &str = "create_plan";
pub const UPDATE_PLAN_TOOL_NAME: &str = "update_plan";
pub const READ_PLAN_TOOL_NAME: &str = "read_plan";
pub const SUBMIT_PLAN_TOOL_NAME: &str = "submit_plan";
pub const PLAN_AUTHORING_TOOL_NAMES: [&str; 4] = [
    CREATE_PLAN_TOOL_NAME,
    UPDATE_PLAN_TOOL_NAME,
    READ_PLAN_TOOL_NAME,
    SUBMIT_PLAN_TOOL_NAME,
];
pub const RECONCILE_REPORTS_TOOL_NAME: &str = "reconcile_reports";
pub const SUBMIT_IMPLEMENTATION_REVIEW_TOOL_NAME: &str = "submit_implementation_review";
pub const SUBMIT_FIX_RESULT_TOOL_NAME: &str = "submit_fix_result";
