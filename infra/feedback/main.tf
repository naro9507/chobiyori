terraform {
  required_version = ">= 1.13, < 2.0"

  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "5.19.1"
    }
  }
}

provider "cloudflare" {}

variable "cloudflare_account_id" {
  description = "Cloudflare account ID"
  type        = string

  validation {
    condition     = can(regex("^[0-9a-f]{32}$", var.cloudflare_account_id))
    error_message = "Enter the 32-character Cloudflare account ID."
  }
}

variable "workers_subdomain" {
  description = "The account's existing workers.dev subdomain (the name before .workers.dev)"
  type        = string

  validation {
    condition     = can(regex("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$", var.workers_subdomain))
    error_message = "Enter only the subdomain name, without .workers.dev."
  }
}

variable "worker_name" {
  description = "Worker and R2 bucket name"
  type        = string
  default     = "chobiyori-feedback"

  validation {
    condition     = can(regex("^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$", var.worker_name))
    error_message = "Use 3–63 lowercase letters, numbers or hyphens, starting and ending with a letter or number."
  }
}

variable "retention_days" {
  description = "R2 retention period for reports and attachments"
  type        = number
  default     = 90

  validation {
    condition     = var.retention_days >= 1 && floor(var.retention_days) == var.retention_days
    error_message = "Use a positive whole number of days."
  }
}

locals {
  hostname = "${var.worker_name}.${var.workers_subdomain}.workers.dev"
}

resource "cloudflare_r2_bucket" "reports" {
  account_id = var.cloudflare_account_id
  name       = var.worker_name
  location   = "apac"
}

resource "cloudflare_r2_managed_domain" "reports" {
  account_id  = var.cloudflare_account_id
  bucket_name = cloudflare_r2_bucket.reports.name
  enabled     = false
}

resource "cloudflare_r2_bucket_lifecycle" "reports" {
  account_id  = var.cloudflare_account_id
  bucket_name = cloudflare_r2_bucket.reports.name

  rules = [{
    id         = "expire-reports"
    enabled    = true
    conditions = { prefix = "reports/" }
    delete_objects_transition = {
      condition = {
        type    = "Age"
        max_age = var.retention_days * 86400
      }
    }
  }]
}

resource "cloudflare_turnstile_widget" "feedback" {
  account_id = var.cloudflare_account_id
  name       = var.worker_name
  domains    = [local.hostname]
  mode       = "managed"
}

resource "cloudflare_worker" "feedback" {
  account_id = var.cloudflare_account_id
  name       = var.worker_name
  subdomain = {
    enabled          = true
    previews_enabled = false
  }
}

resource "cloudflare_worker_version" "feedback" {
  account_id         = var.cloudflare_account_id
  worker_id          = cloudflare_worker.feedback.id
  compatibility_date = "2026-11-01"
  main_module        = "worker.mjs"

  modules = [for name in ["worker.mjs", "form.mjs"] : {
    name         = name
    content_type = "application/javascript+module"
    content_file = "${path.module}/${name}"
  }]

  bindings = [
    {
      name        = "REPORTS"
      type        = "r2_bucket"
      bucket_name = cloudflare_r2_bucket.reports.name
    },
    {
      name = "TURNSTILE_SITE_KEY"
      type = "plain_text"
      text = cloudflare_turnstile_widget.feedback.sitekey
    },
    {
      name = "TURNSTILE_SECRET"
      type = "secret_text"
      text = cloudflare_turnstile_widget.feedback.secret
    },
    {
      name         = "SUBMISSIONS"
      type         = "ratelimit"
      namespace_id = "60421648"
      simple = {
        limit  = 5
        period = 60
      }
    },
  ]

  lifecycle {
    create_before_destroy = true
  }
}

resource "cloudflare_workers_deployment" "feedback" {
  account_id  = var.cloudflare_account_id
  script_name = cloudflare_worker.feedback.name
  strategy    = "percentage"
  versions = [{
    percentage = 100
    version_id = cloudflare_worker_version.feedback.id
  }]

  depends_on = [
    cloudflare_r2_bucket_lifecycle.reports,
    cloudflare_r2_managed_domain.reports,
  ]
}

output "feedback_form_url" {
  description = "Set this URL as VITE_CHOBIYORI_FEEDBACK_FORM_URL in the app build."
  value       = "https://${local.hostname}/"
  depends_on  = [cloudflare_workers_deployment.feedback]
}

output "reports_bucket" {
  description = "Private R2 bucket for operator review"
  value       = cloudflare_r2_bucket.reports.name
}
