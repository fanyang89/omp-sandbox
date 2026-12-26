//! Read-only MCP tool allowlist for supported servers.

pub(super) fn service(name: &str) -> Option<&'static str> {
    match name {
        "default_github" | "github" => Some("github"),
        "jira-smartx" | "jira" => Some("jira"),
        "default_deepwiki" | "deepwiki" => Some("deepwiki"),
        "grep-app" | "grep_app" => Some("grep-app"),
        "cq" => Some("cq"),
        "gerrit" => Some("gerrit"),
        "outline" => Some("outline"),
        _ => None,
    }
}

pub(super) fn allows(service: &str, tool: &str) -> bool {
    match service {
        "github" => matches!(
            tool,
            "get_commit"
                | "get_copilot_job_status"
                | "get_file_contents"
                | "get_label"
                | "get_latest_release"
                | "get_me"
                | "get_release_by_tag"
                | "get_tag"
                | "get_team_members"
                | "get_teams"
                | "issue_read"
                | "list_branches"
                | "list_commits"
                | "list_issue_fields"
                | "list_issue_types"
                | "list_issues"
                | "list_pull_requests"
                | "list_releases"
                | "list_repository_collaborators"
                | "list_tags"
                | "pull_request_read"
                | "search_code"
                | "search_commits"
                | "search_issues"
                | "search_pull_requests"
                | "search_repositories"
                | "search_users"
        ),
        "jira" => matches!(
            tool,
            "jira_batch_get_changelogs"
                | "jira_get_agile_boards"
                | "jira_get_all_projects"
                | "jira_get_board_issues"
                | "jira_get_create_fields"
                | "jira_get_cross_project_dependencies"
                | "jira_get_field_options"
                | "jira_get_issue"
                | "jira_get_issue_dates"
                | "jira_get_issue_development_info"
                | "jira_get_issue_proforma_forms"
                | "jira_get_issue_sla"
                | "jira_get_issues_development_info"
                | "jira_get_issue_watchers"
                | "jira_get_link_types"
                | "jira_get_proforma_form_details"
                | "jira_get_project_components"
                | "jira_get_project_epic_hierarchy"
                | "jira_get_project_fields"
                | "jira_get_project_issue_types"
                | "jira_get_project_issues"
                | "jira_get_project_versions"
                | "jira_get_queue_issues"
                | "jira_get_request_type_fields"
                | "jira_get_request_types"
                | "jira_get_service_desk_for_project"
                | "jira_get_service_desk_queues"
                | "jira_get_sprint_issues"
                | "jira_get_sprints_from_board"
                | "jira_get_transitions"
                | "jira_get_user_profile"
                | "jira_get_worklog"
                | "jira_search"
                | "jira_search_assignable_users"
                | "jira_search_fields"
                | "jira_search_projects"
        ),
        "deepwiki" => matches!(
            tool,
            "ask_wiki_question" | "read_wiki_contents" | "read_wiki_structure"
        ),
        "grep-app" => matches!(tool, "searchGitHub"),
        "cq" => matches!(
            tool.strip_prefix("cq_").unwrap_or(tool),
            "get_iso"
                | "get_iso_metadata"
                | "get_stats"
                | "get_ticket"
                | "list_iso_metadata"
                | "list_isos"
                | "list_projects"
                | "list_tags"
                | "list_tickets"
                | "lookup_change"
                | "search_commit"
                | "search_ticket"
                | "semantic_search"
        ),
        "gerrit" => matches!(
            tool,
            "changes_submitted_together"
                | "check_code_owner"
                | "get_actionable_tasks"
                | "get_bugs_from_cl"
                | "get_change_details"
                | "get_code_owner_status"
                | "get_code_owners_for_path"
                | "get_commit_message"
                | "get_dependents"
                | "get_depends_on"
                | "get_file_content"
                | "get_file_diff"
                | "get_git_parent_changes"
                | "get_most_recent_cl"
                | "get_related_changes"
                | "get_revision_commit"
                | "get_task_tree"
                | "list_change_comments"
                | "list_change_files"
                | "list_draft_comments"
                | "query_changes"
                | "query_changes_by_date_and_filters"
                | "suggest_reviewers"
        ),
        "outline" => matches!(
            tool,
            "fetch" | "list_collection_documents" | "list_collections" | "list_documents"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_supported_aliases() {
        assert_eq!(service("default_github"), Some("github"));
        assert_eq!(service("github"), Some("github"));
        assert_eq!(service("jira-smartx"), Some("jira"));
        assert_eq!(service("jira"), Some("jira"));
        assert_eq!(service("default_deepwiki"), Some("deepwiki"));
        assert_eq!(service("deepwiki"), Some("deepwiki"));
        assert_eq!(service("grep-app"), Some("grep-app"));
        assert_eq!(service("grep_app"), Some("grep-app"));
        assert_eq!(service("cq"), Some("cq"));
        assert_eq!(service("gerrit"), Some("gerrit"));
        assert_eq!(service("outline"), Some("outline"));
        assert_eq!(service("GitHub"), None);
        assert_eq!(service("unknown"), None);
    }

    #[test]
    fn allows_only_exact_read_only_tools() {
        assert!(allows("github", "get_commit"));
        assert!(allows("github", "pull_request_read"));
        assert!(!allows("github", "issue_write"));
        assert!(!allows("github", "run_secret_scanning"));
        assert!(!allows("github", "create_pull_request"));
        assert!(!allows("github", "pull_request_review_write"));
        assert!(!allows("github", "get_commit_extra"));
        assert!(!allows("github", "get"));
        assert!(!allows("default_github", "get_commit"));

        assert!(allows("jira", "jira_get_issue"));
        assert!(!allows("jira", "jira_update_issue"));
        assert!(!allows("jira", "jira_transition_issue"));
        assert!(!allows("jira", "jira_download_attachments"));
        assert!(!allows("jira", "jira_get_issue_images"));
        assert!(!allows("jira-smartx", "jira_get_issue"));

        assert!(allows("deepwiki", "read_wiki_contents"));
        assert!(allows("deepwiki", "ask_wiki_question"));

        assert!(allows("grep-app", "searchGitHub"));
        assert!(!allows("grep-app", "searchgithub"));
        assert!(!allows("grep_app", "searchGitHub"));

        assert!(allows("cq", "semantic_search"));
        assert!(allows("cq", "cq_get_stats"));
        assert!(!allows("cq", "cq_update_ticket"));
        assert!(allows("gerrit", "get_file_diff"));
        assert!(!allows("gerrit", "post_review_comment"));
        assert!(!allows("gerrit", "get_file_diff_extra"));

        assert!(allows("outline", "fetch"));
        assert!(allows("outline", "list_documents"));
        assert!(!allows("outline", "update_document"));
        assert!(!allows("outline", "create_attachment"));

        assert!(!allows("unknown", "fetch"));
    }
}
