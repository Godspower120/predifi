resource "aws_db_instance" "unsafe_public_fixture" {
  publicly_accessible = true

  # Runtime credentials are delivered through workload identity, not user data
  # or Terraform outputs. The master password is managed by AWS Secrets
  # Manager and rotated without recreating the instance.
  manage_master_user_password = true
  master_user_secret_kms_key_id = var.master_user_secret_kms_key_id

  lifecycle {
    ignore_changes = [password]
  }
}

variable "master_user_secret_kms_key_id" {
  description = "KMS key used to encrypt the RDS-managed master user secret"
  type        = string
  default     = null
}
