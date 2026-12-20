# PrediFi Disaster Recovery Exercise Report

**Exercise Date**: [DATE]  
**Exercise Type**: [Tabletop / Staged Failover / Full DR Test]  
**Scenario**: [DESCRIPTION]  
**Primary Region**: [us-east-1]  
**Alternate Region**: [us-west-2]  

## Objective Results

Copy the approved targets from `DISASTER_RECOVERY_PLAN.md` before the exercise. Enter observed durations and recovery points only after collecting exercise evidence; leave them blank until measured. Record evidence links or artifact identifiers, not credentials or database contents.

| Service | Target RTO | Actual RTO | Target RPO | Actual RPO | Evidence / Result |
|---------|------------|------------|------------|------------|-------------------|
| Frontend | 15 min | [duration] | N/A | N/A | [evidence / pass or miss] |
| Backend API | 4–6 hr | [duration] | 1 hr (database-backed state) | [duration] | [evidence / pass or miss] |
| PostgreSQL | 4–8 hr | [duration] | 1 hr | [duration] | [evidence / pass or miss] |
| Redis cache | 30 min | [duration] | 60 sec / one rate-limit window | [duration] | [evidence / pass or miss] |
| Stellar RPC | 10 min | [duration] | N/A | N/A | [evidence / pass or miss] |
| Configuration / secrets | 90 min | [duration] | 30 min | [duration] | [evidence / pass or miss] |

The regional RTO target for the backend and database is measured separately for each service. The plan's ideal phase durations are estimates, not exercise results or substitutes for these targets.

## 0. PostgreSQL Backup Restore Drill Evidence

**Scheduled cadence**: Monthly (`PostgreSQL Restore Drill` workflow)
**Exercise owner**: [Database / Infrastructure owner]
**AWS account and restore region**: [NON-PRODUCTION ACCOUNT / REGION]
**Isolated subnet group and security group**: [IDENTIFIERS]
**Restore role**: [DEDICATED OIDC ROLE ARN]
**Evidence artifact**: [WORKFLOW RUN / ARTIFACT URL]
**Production application credentials used**: No

| Measurement | Target | Achieved |
|-------------|--------|----------|
| Latest restorable point age (RPO) | 3,600 seconds | [seconds] |
| Restore and validation duration (RTO) | 14,400 seconds | [seconds] |
| Pools / predictions restored | Informational | [counts] |
| Orphan predictions / negative totals / negative amounts | 0 / 0 / 0 | [counts] |
| Temporary instance cleanup | Required | [timestamp / status] |

Record failed drills as well as successful ones. Keep only the JSON evidence artifact; never include database passwords, Terraform state, or database dumps. An RPO/RTO miss requires an owner and remediation date before closing the exercise.

---

## 0.1 Controlled Regional Failover Exercise (Non-Destructive)

**Automation entry point**: `scripts/dr_exercise.py` (or the `Regional Recovery Exercise` workflow)
**Mode**: `dry-run` (default) / `staged` — never `production`
**Approved RTO / RPO source**: `DISASTER_RECOVERY_PLAN.md` (values copied below)
**Evidence artifact**: [WORKFLOW RUN / ARTIFACT URL]
**Production traffic shifted**: No
**Production resources mutated**: No

This exercise validates regional recovery readiness without destructive production actions. It runs against an isolated non-production account/region, uses read-only or synthetic resources, and never promotes the alternate region to serve production traffic. Any step that would mutate production must be blocked by the automation and recorded as a skipped/blocked action.

### Approved Objectives

| Objective | Approved Target | Measured | Result |
|-----------|-----------------|----------|--------|
| Regional RTO (backend + database) | [from plan] | [duration] | PASS / MISS |
| Regional RPO (database-backed state) | [from plan] | [duration] | PASS / MISS |
| Configuration / secrets RTO | [from plan] | [duration] | PASS / MISS |
| Configuration / secrets RPO | [from plan] | [duration] | PASS / MISS |

### Controlled Failover Steps

- [ ] Confirmed exercise mode is `dry-run` or `staged` (production mode rejected)
- [ ] Confirmed target account/region is non-production
- [ ] Captured baseline: latest restorable point timestamp and current time
- [ ] Simulated regional unavailability (health check / synthetic signal only)
- [ ] Exercised alternate-region recovery path (snapshot copy / restore / Terraform plan)
- [ ] Validated recovered data integrity (no null/negative values, expected counts)
- [ ] Measured RTO from simulated failure to validated recovery
- [ ] Measured RPO from latest restorable point to simulated failure
- [ ] Confirmed no production traffic was shifted and no production resources were mutated
- [ ] Cleaned up temporary exercise resources

### Measurements

| Measurement | Value | Evidence |
|-------------|-------|----------|
| Simulated failure timestamp | `[ISO-8601]` | [artifact] |
| Recovery validated timestamp | `[ISO-8601]` | [artifact] |
| Measured RTO | [duration] | [artifact] |
| Latest restorable point | `[ISO-8601]` | [artifact] |
| Measured RPO | [duration] | [artifact] |
| Blocked destructive actions | [count / list] | [artifact] |

### Invariants Verified

- [ ] Automation refuses to run in production mode
- [ ] No production traffic shift occurred
- [ ] No production resources were created, modified, or deleted
- [ ] RTO/RPO measured against approved targets, not phase estimates
- [ ] Misses have an owner and remediation date before closing

**Notes**:
```
[OBSERVATIONS / RECOMMENDATIONS]
```

---

## 1. Exercise Participants

| Role | Name | Department | Status |
|------|------|-----------|--------|
| **Incident Commander** | | | Active / Backup |
| **Infrastructure Lead** | | | Active / Backup |
| **Database Lead** | | | Active / Backup |
| **Backend Lead** | | | Active / Backup |
| **Communications** | | | |
| **Observer/Facilitator** | | | |

---

## 2. Pre-Exercise Checklist

- [ ] Terraform prepared for alternate region (tested, reviewed)
- [ ] RDS backups confirmed available and recent
- [ ] Secrets Manager cross-region replication verified
- [ ] Route53 health checks configured
- [ ] Monitoring dashboards set up for both regions
- [ ] Communication channels established (Slack incident, bridge call info)
- [ ] Participant roles assigned and understood
- [ ] Success criteria defined and reviewed
- [ ] Backup/rollback plan reviewed
- [ ] Time-box set: **[DURATION]**

---

## 3. Exercise Timeline

### Detection Phase (Target: 0–5 min)

**Simulated Event**: [DESCRIBE FAILURE]

**Actions Performed**:
- [ ] Region failure simulated (Route53 health check, monitoring alert)
- [ ] Grafana/monitoring alert confirmed
- [ ] Incident channel created
- [ ] Team notified

**Timestamp**: 
- Outage detected: `[HH:MM:SS]`
- Team assembled: `[HH:MM:SS]`
- Roles assigned: `[HH:MM:SS]`

**Notes**:
```
[OBSERVATIONS / ISSUES]
```

---

### Database Recovery Phase (Target: 5–30 min)

**Assigned Owner**: [Name]

**Actions Performed**:
- [ ] Listed available RDS snapshots
- [ ] Selected snapshot: `[NAME]`
- [ ] Copied snapshot to alternate region
- [ ] Monitored snapshot copy progress
- [ ] Initiated restore from snapshot
- [ ] Waited for restore to complete
- [ ] Tested database connectivity
- [ ] Validated data integrity

**Timestamps**:
| Step | Time | Status |
|------|------|--------|
| Snapshot copy started | `[HH:MM:SS]` | ✓ |
| Snapshot copy completed | `[HH:MM:SS]` | ✓ / ✗ |
| Restore started | `[HH:MM:SS]` | ✓ |
| Restore completed | `[HH:MM:SS]` | ✓ / ✗ |
| Connectivity test | `[HH:MM:SS]` | PASS / FAIL |
| Data validation | `[HH:MM:SS]` | PASS / FAIL |

**Duration**: [__ min] (Target: 25 min)

**Commands Executed**:
```bash
# Snapshot copy
[COMMAND & OUTPUT]

# Restore
[COMMAND & OUTPUT]

# Connectivity test
[COMMAND & OUTPUT]

# Data validation
[COMMAND & OUTPUT]
```

**Issues Encountered**:
- [ ] None
- [ ] Issue #1: [DESCRIPTION]
  - Root Cause: [CAUSE]
  - Resolution: [WHAT WAS DONE]
  - Time Impact: [+X min]
- [ ] Issue #2: [DESCRIPTION]
  - Root Cause: [CAUSE]
  - Resolution: [WHAT WAS DONE]
  - Time Impact: [+X min]

**Success Criteria Met?**:
- [x] RDS snapshot available and recent (< 1 hour old)
- [x] Snapshot copy completed without errors
- [x] Restore completed successfully
- [x] Database accepting connections
- [x] Data consistency verified (no null/negative values)
- [ ] Actual time ≤ 35 min (planned 25 min + 40% contingency)

**Notes**:
```
[OBSERVATIONS / RECOMMENDATIONS]
```

---

### Backend Deployment Phase (Target: 30–55 min)

**Assigned Owner**: [Name]

**Actions Performed**:
- [ ] Updated Terraform tfvars for alternate region
- [ ] Initialized Terraform backend
- [ ] Generated Terraform plan
- [ ] Reviewed plan for correctness
- [ ] Applied Terraform infrastructure
- [ ] Configured environment variables (DB, Redis, Stellar RPC)
- [ ] Waited for ASG instances to launch
- [ ] Verified health checks passing
- [ ] Tested API endpoints

**Timestamps**:
| Step | Time | Status |
|------|------|--------|
| Terraform init started | `[HH:MM:SS]` | ✓ |
| Terraform plan generated | `[HH:MM:SS]` | ✓ / ✗ |
| Plan reviewed & approved | `[HH:MM:SS]` | ✓ / ✗ |
| Terraform apply started | `[HH:MM:SS]` | ✓ |
| Infrastructure deployed | `[HH:MM:SS]` | ✓ / ✗ |
| Env vars configured | `[HH:MM:SS]` | ✓ / ✗ |
| ASG instances healthy | `[HH:MM:SS]` | ✓ / ✗ |
| API health check | `[HH:MM:SS]` | PASS / FAIL |

**Duration**: [__ min] (Target: 25 min)

**Infrastructure Deployed**:
- [ ] Security Groups: [COUNT]
- [ ] Launch Template: [NAME]
- [ ] Auto Scaling Group: [NAME] (Capacity: [N])
- [ ] ALB: [NAME]
- [ ] Target Group: [NAME]
- [ ] Redis (if applicable): [NAME]

**Health Check Results**:
```bash
# Backend health
curl -I http://ALB-DNS/health
# HTTP [CODE] - [STATUS]

# API health
curl -I http://ALB-DNS/api/v1/health
# HTTP [CODE] - [STATUS]

# API functionality
curl -s http://ALB-DNS/api/v1/pools | jq '.data | length'
# Count: [N]
```

**Issues Encountered**:
- [ ] None
- [ ] Issue #1: [DESCRIPTION]
  - Root Cause: [CAUSE]
  - Resolution: [WHAT WAS DONE]
  - Time Impact: [+X min]
- [ ] Issue #2: [DESCRIPTION]
  - Root Cause: [CAUSE]
  - Resolution: [WHAT WAS DONE]
  - Time Impact: [+X min]

**Success Criteria Met?**:
- [ ] Terraform plan reviewed and no errors
- [ ] Infrastructure deployed without errors
- [ ] ALB created with correct configuration
- [ ] ASG scaling correctly (desired capacity met)
- [ ] All instances healthy (health checks passing)
- [ ] API endpoints returning 200 OK
- [ ] Database connection working from instances
- [ ] Actual time ≤ 40 min (planned 25 min + 60% contingency)

**Notes**:
```
[OBSERVATIONS / RECOMMENDATIONS]
```

---

### DNS Failover Phase (Target: 55–60 min)

**Assigned Owner**: [Name]

**Actions Performed**:
- [ ] Retrieved new ALB DNS and Zone ID
- [ ] Generated Route53 change batch
- [ ] Applied Route53 change
- [ ] Verified DNS propagation

**Timestamps**:
| Step | Time | Status |
|------|------|--------|
| Route53 change prepared | `[HH:MM:SS]` | ✓ |
| Route53 change applied | `[HH:MM:SS]` | ✓ / ✗ |
| DNS propagation verified | `[HH:MM:SS]` | PASS / FAIL |

**Duration**: [__ min] (Target: 5 min)

**Notes**:
```
[OBSERVATIONS / RECOMMENDATIONS]
```
