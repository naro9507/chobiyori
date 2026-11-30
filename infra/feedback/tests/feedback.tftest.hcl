mock_provider "cloudflare" {}

variables {
  cloudflare_account_id = "0123456789abcdef0123456789abcdef"
  workers_subdomain     = "example-account"
}

run "plan_feedback" {
  command = plan

  assert {
    condition     = output.feedback_form_url == "https://chobiyori-feedback.example-account.workers.dev/"
    error_message = "The app must use the Worker URL."
  }

  assert {
    condition     = cloudflare_r2_managed_domain.reports.enabled == false
    error_message = "R2 public access must remain disabled."
  }

  assert {
    condition     = cloudflare_r2_bucket_lifecycle.reports.rules[0].delete_objects_transition.condition.max_age == 90 * 86400
    error_message = "Reports and attachments must expire after 90 days by default."
  }
}
