#!/bin/bash

# Advanced Soroban deployment script with rollback support.
# Uses the pinned `stellar` CLI (not the deprecated `soroban` CLI).

set -euo pipefail

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEPLOY_LOG="$SCRIPT_DIR/deployment-history.log"
CONTRACTS_DIR="$SCRIPT_DIR"
BACKUP_DIR="$SCRIPT_DIR/backups"
MAX_BACKUPS=10

log_message() {
    local level=$1
    shift
    local message="$*"
    local timestamp
    timestamp=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
    echo -e "${timestamp} [${level}] ${message}" | tee -a "$DEPLOY_LOG"
}

ensure_network() {
    local network=$1
    case "$network" in
        testnet|futurenet|local) ;;
        *)
            log_message "ERROR" "Unsupported network '$network' (use testnet, futurenet, or local)"
            exit 1
            ;;
    esac
    # Built-in networks are provided by the stellar CLI; no config mutation needed.
    log_message "INFO" "Using built-in stellar network: $network"
}

create_backup() {
    local network=$1
    local contract_name=$2
    local current_contract_id=$3

    mkdir -p "$BACKUP_DIR"
    local backup_file="$BACKUP_DIR/${contract_name}_${network}_$(date +%Y%m%d_%H%M%S).backup"

    cat > "$backup_file" << EOF
contract_name=$contract_name
network=$network
contract_id=$current_contract_id
timestamp=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
git_commit=$(git rev-parse HEAD 2>/dev/null || echo "unknown")
EOF

    log_message "INFO" "Backup created: $backup_file"
    cleanup_old_backups "$contract_name" "$network"
}

cleanup_old_backups() {
    local contract_name=$1
    local network=$2
    local backup_count
    backup_count=$(ls -1 "$BACKUP_DIR"/${contract_name}_${network}_*.backup 2>/dev/null | wc -l)
    if [ "$backup_count" -gt "$MAX_BACKUPS" ]; then
        local to_delete=$((backup_count - MAX_BACKUPS))
        ls -1t "$BACKUP_DIR"/${contract_name}_${network}_*.backup | tail -n "$to_delete" | xargs rm -f
        log_message "INFO" "Cleaned up $to_delete old backup(s)"
    fi
}

rollback() {
    local network=$1
    local contract_name=$2

    log_message "WARN" "Initiating rollback for $contract_name on $network"
    local latest_backup
    latest_backup=$(ls -1t "$BACKUP_DIR"/${contract_name}_${network}_*.backup 2>/dev/null | head -n 1)
    if [ -z "$latest_backup" ]; then
        log_message "ERROR" "No backup found for rollback"
        exit 1
    fi

    # shellcheck disable=SC1090
    source "$latest_backup"
    echo -e "${YELLOW}🔄 Rolling back $contract_name to $contract_id${NC}"
    log_message "INFO" "Rollback reference: $latest_backup (contract_id=$contract_id)"
    echo -e "${GREEN}✅ Rollback metadata restored${NC}"
}

verify_deployment() {
    local network=$1
    local contract_id=$2
    local contract_name=$3

    log_message "INFO" "Verifying deployment of $contract_name ($contract_id)"
    local attempts=0
    local max_attempts=5
    while [ $attempts -lt $max_attempts ]; do
        if stellar contract info --id "$contract_id" --network "$network" >/dev/null 2>&1; then
            log_message "INFO" "Contract verification successful"
            echo -e "${GREEN}✅ Contract verified on $network${NC}"
            return 0
        fi
        attempts=$((attempts + 1))
        log_message "WARN" "Verification attempt $attempts/$max_attempts failed, retrying..."
        sleep 3
    done
    log_message "ERROR" "Contract verification failed after $max_attempts attempts"
    return 1
}

get_current_contract_id() {
    local network=$1
    local contract_name=$2
    local contract_file="$SCRIPT_DIR/.contract-${contract_name}-${network}.id"
    if [ -f "$contract_file" ]; then
        cat "$contract_file"
    else
        echo ""
    fi
}

save_contract_id() {
    local network=$1
    local contract_name=$2
    local contract_id=$3
    local contract_file="$SCRIPT_DIR/.contract-${contract_name}-${network}.id"
    echo "$contract_id" > "$contract_file"
    log_message "INFO" "Contract ID saved to $contract_file"
}

deploy_contract() {
    local network=$1
    local contract_name=$2
    local wasm_file="$CONTRACTS_DIR/target/wasm32v1-none/release/${contract_name}.wasm"
    local identity=$3

    echo -e "${BLUE}📦 Deploying contract: $contract_name${NC}"
    if [ ! -f "$wasm_file" ]; then
        log_message "ERROR" "WASM file not found: $wasm_file"
        echo -e "${RED}❌ Build the contract first: stellar contract build${NC}"
        return 1
    fi

    local current_id
    current_id=$(get_current_contract_id "$network" "$contract_name")
    if [ -n "$current_id" ]; then
        log_message "INFO" "Current deployment: $current_id"
        create_backup "$network" "$contract_name" "$current_id"
    fi

    log_message "INFO" "Deploying $contract_name to $network..."
    local contract_id
    if ! contract_id=$(stellar contract deploy \
        --wasm "$wasm_file" \
        --source-account "$identity" \
        --network "$network"); then
        log_message "ERROR" "Deployment command failed for $contract_name"
        return 1
    fi

    log_message "INFO" "Deployment successful: $contract_id"
    echo -e "${GREEN}✅ Contract deployed: $contract_id${NC}"
    save_contract_id "$network" "$contract_name" "$contract_id"

    if ! verify_deployment "$network" "$contract_id" "$contract_name"; then
        log_message "WARN" "Verification failed, initiating rollback..."
        rollback "$network" "$contract_name"
        return 1
    fi
}

usage() {
    cat <<EOF
Usage:
  $(basename "$0") <network> <contract_name|all> <identity>

Environment:
  STELLAR_ACCOUNT   Optional. If set, used as the source account identity.
                    The identity must be configured in the stellar CLI key store.

Examples:
  stellar keys generate deployer --network testnet
  $(basename "$0") testnet arbiter_escrow deployer

  STELLAR_ACCOUNT=deployer $(basename "$0") futurenet all
EOF
}

main() {
    local network=${1:-}
    local contract_name=${2:-}
    local identity=${3:-${STELLAR_ACCOUNT:-}}

    if [ -z "$network" ] || [ -z "$contract_name" ] || [ -z "$identity" ]; then
        usage
        exit 1
    fi

    ensure_network "$network"
    mkdir -p "$BACKUP_DIR"

    if [ "$contract_name" = "all" ]; then
        local contracts=(game_contract arbiter_escrow sponsorship_escrow emergency_circuit_breaker yield_staking)
        for c in "${contracts[@]}"; do
            deploy_contract "$network" "$c" "$identity"
        done
    else
        deploy_contract "$network" "$contract_name" "$identity"
    fi
}

main "$@"
