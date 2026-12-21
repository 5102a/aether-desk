#!/usr/bin/env bash
# AetherDesk NET-04: one-command self-hosted iroh-relay deployment and health check.
#
# Subcommands:
#   command  Render a single copy-paste deployment command for a Linux server.
#   deploy   Preflight, render config, inject the relay token safely and start compose.
#   health   Verify service, config, ports, TLS certificate and access-control wiring.
#
# Design constraints:
#   * Long-lived relay tokens never appear in argv, stdout, stderr, logs or state files.
#     Tokens are generated on the server, read from a 600 file or from an environment
#     variable, and written only to the 600 `.env` file consumed by Docker Compose.
#   * Preconditions are checked before anything is written. Blockers exit with code 2 and
#     include a reason plus remediation step.
#   * Re-running deploy is idempotent: identical config is kept, existing config drift is
#     never overwritten without --reconfigure (backup written to *.bak), existing token is
#     preserved unless --rotate-token is passed, and the compose project/container names are
#     fixed so no duplicate service/container is created.
#   * health never treats an HTTP 200 as sufficient: it checks files, rendered config,
#     secret file permissions, container count/state/image/port bindings, container token
#     injection, listening ports, TLS chain/hostname/expiry/SAN and the relay HTTP shape.
#     Protocol-level token rejection still requires the isolated relay_probe exercise from
#     deploy/relay/README.md and is reported as an explicit boundary.
set -uo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
PROG="aether-relay-deploy"

IMAGE="n0computer/iroh-relay:v1.6.0"
COMPOSE_PROJECT="aether-relay"
CONTAINER_NAME="aether-iroh-relay"
STATE_FILE_NAME="deploy-state.json"
ENV_FILE_NAME=".env"
TOML_FILE_NAME="iroh-relay.toml"
COMPOSE_FILE_NAME="docker-compose.yml"
PLACEHOLDER_DOMAIN="relay.example.com"
PLACEHOLDER_EMAIL="admin@example.com"
DEFAULT_STACK_DIR="/opt/aether-relay"
MIN_TOKEN_LEN=32
MAX_TOKEN_LEN=256
TLS_MIN_VALID_SECONDS=604800

# ---------------------------------------------------------------------------
# Output helpers
# ---------------------------------------------------------------------------

json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/\\n}"
  s="${s//$'\r'/}"
  s="${s//$'\t'/ }"
  printf '%s' "$s"
}

redact_value() {
  local text="$1" secret="$2"
  if [ -n "$secret" ]; then
    printf '%s' "${text//"$secret"/[REDACTED]}"
  else
    printf '%s' "$text"
  fi
}

# ---------------------------------------------------------------------------
# Blockers (preconditions / usage). Exit code 2.
# ---------------------------------------------------------------------------

BLOCKER_CODES=()
BLOCKER_REASONS=()
BLOCKER_REMEDIATIONS=()

add_blocker() {
  BLOCKER_CODES+=("$1")
  BLOCKER_REASONS+=("$2")
  BLOCKER_REMEDIATIONS+=("$3")
}

has_blockers() {
  [ "${#BLOCKER_CODES[@]}" -gt 0 ]
}

emit_blockers_and_exit() {
  local json="$1"
  local n="${#BLOCKER_CODES[@]}"
  local i
  if [ "$json" = "1" ]; then
    printf '{"status":"blocked","blockers":['
    for i in "${!BLOCKER_CODES[@]}"; do
      if [ "$i" -gt 0 ]; then printf ','; fi
      printf '{"code":"%s","reason":"%s","remediation":"%s"}' \
        "$(json_escape "${BLOCKER_CODES[$i]}")" \
        "$(json_escape "${BLOCKER_REASONS[$i]}")" \
        "$(json_escape "${BLOCKER_REMEDIATIONS[$i]}")"
    done
    printf ']}\n'
  else
    printf 'BLOCKED %s: %s blocker(s)\n' "$PROG" "$n" >&2
    for i in "${!BLOCKER_CODES[@]}"; do
      printf '  - [%s] %s\n' "${BLOCKER_CODES[$i]}" "${BLOCKER_REASONS[$i]}" >&2
      printf '    remediation: %s\n' "${BLOCKER_REMEDIATIONS[$i]}" >&2
    done
  fi
  exit 2
}

usage_error() {
  add_blocker "invalid_arguments" "$1" "Run: bash $SCRIPT_DIR/aether-relay-deploy.sh --help"
  emit_blockers_and_exit "${JSON_OUT:-0}"
}

usage() {
  cat <<'EOF'
AetherDesk self-hosted iroh-relay deploy kit (NET-04)

Usage:
  bash aether-relay-deploy.sh command [options]
  bash aether-relay-deploy.sh deploy  [options]
  bash aether-relay-deploy.sh health  [options]

Common options:
  --domain <fqdn>            Public relay hostname (e.g. relay.mydomain.com). Required for command/deploy.
  --acme-email <email>       ACME contact email for Let's Encrypt. Required for command/deploy.
  --token-source <source>    Relay access token source (default: generate):
                               generate          generate 32 random bytes on the server (recommended)
                               env:<VAR>         read token from environment variable <VAR>
                               file:/abs/path    read token from a 600-permission file on the server
  --stack-dir <dir>          Deployment directory (default: /opt/aether-relay)
  --json                     Emit machine-readable JSON output

command options:
  --server [user@]host       SSH target for the generated command (default: root@<domain>)
  --mode ssh|local           ssh: stream kit over SSH and deploy (default); local: run on this server

deploy options:
  --expect-ip <ip>           Expected server IP for the DNS preflight (for 1:1 NAT hosts)
  --reconfigure              Back up and replace drifted/generated config files (*.bak)
  --rotate-token             Back up .env and write a new token from the selected token source

health options:
  --domain <fqdn>            Optional override when deploy-state.json is unavailable

Exit codes:
  0  success / healthy
  1  runtime failure / unhealthy health check
  2  blocked preconditions or invalid arguments

Security:
  Tokens are never accepted as command-line values and are never printed. Only the 600
  `<stack-dir>/.env` file and the container environment hold the token.
EOF
}

# ---------------------------------------------------------------------------
# Validation helpers
# ---------------------------------------------------------------------------

TOKEN_KIND="generate"
TOKEN_SOURCE_RAW="generate"
TOKEN_ENV_NAME=""
TOKEN_FILE_PATH=""

validate_domain_into() {
  local raw="$1" d tld
  d=$(printf '%s' "$raw" | tr 'A-Z' 'a-z')
  if [ -z "$d" ] || [ "${#d}" -gt 253 ]; then
    add_blocker "invalid_domain" "domain must be a non-empty DNS name up to 253 characters" \
      "pass a public hostname such as relay.mydomain.com"
    return 1
  fi
  if [[ ! "$d" =~ ^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$ ]]; then
    add_blocker "invalid_domain" "domain is not a valid FQDN (no IP literals, no localhost)" \
      "use a DNS name with at least one dot, e.g. relay.mydomain.com"
    return 1
  fi
  tld="${d##*.}"
  if [[ "$tld" =~ ^[0-9]+$ ]]; then
    add_blocker "invalid_domain" "domain top-level label cannot be numeric" \
      "use a DNS name with an alphabetic TLD"
    return 1
  fi
  case "$d" in
    example.com|example.org|example.net|*.example.com|*.example.org|*.example.net|*.invalid|localhost)
      add_blocker "domain_placeholder" "domain uses a reserved/placeholder name" \
        "replace it with your real relay hostname whose A/AAAA record points to the server"
      return 1
      ;;
  esac
  DOMAIN="$d"
  return 0
}

validate_email_into() {
  local raw="$1" lower
  lower=$(printf '%s' "$raw" | tr 'A-Z' 'a-z')
  if [ -z "$raw" ] || [ "${#raw}" -gt 254 ]; then
    add_blocker "invalid_acme_email" "ACME email must be a non-empty address up to 254 characters" \
      "pass a monitored mailbox, e.g. ops@mydomain.com"
    return 1
  fi
  if [[ ! "$raw" =~ ^[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$ ]] \
     || [[ "$raw" == .* || "$raw" == *. || "$raw" == *..* ]]; then
    add_blocker "invalid_acme_email" "ACME email is not a valid address" \
      "pass a valid address, e.g. ops@mydomain.com"
    return 1
  fi
  case "$lower" in
    *@example.com|*@example.org|*@example.net|*@example.invalid)
      add_blocker "acme_email_placeholder" "ACME email uses a reserved/placeholder domain" \
        "use a real mailbox you control for Let's Encrypt expiry notices"
      return 1
      ;;
  esac
  ACME_EMAIL="$raw"
  return 0
}

validate_stack_dir_into() {
  local raw="$1" d
  d="$raw"
  while [ "$d" != "/" ] && [ "${d%/}" != "$d" ]; do
    d="${d%/}"
  done
  if [ -z "$d" ] || [ "$d" = "/" ] || [[ "$d" != /* ]] \
     || [[ ! "$d" =~ ^/[A-Za-z0-9._/-]+$ ]] \
     || [[ "$d" == *"//"* ]] \
     || [[ "$d" == *"/./"* || "$d" == *"/../"* || "$d" == *"/.." || "$d" == *"/." ]]; then
    add_blocker "invalid_stack_dir" "stack directory must be an absolute path without '..' or unsafe characters" \
      "use e.g. /opt/aether-relay"
    return 1
  fi
  STACK_DIR="$d"
  return 0
}

validate_token_source_into() {
  local raw="$1" name path
  TOKEN_SOURCE_RAW="$raw"
  case "$raw" in
    generate)
      TOKEN_KIND="generate"
      ;;
    env:*)
      name="${raw#env:}"
      if [[ ! "$name" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
        add_blocker "invalid_token_source" "token source env:<VAR> needs a valid variable name" \
          "use generate, env:<VAR> or file:/abs/path; never pass a token value on the command line"
        return 1
      fi
      TOKEN_KIND="env"
      TOKEN_ENV_NAME="$name"
      ;;
    file:*)
      path="${raw#file:}"
      if [ -z "$path" ] || [[ "$path" != /* ]] \
         || [[ ! "$path" =~ ^/[A-Za-z0-9._/-]+$ ]] \
         || [[ "$path" == *"/../"* || "$path" == *"/.." || "$path" == *"/./" ]]; then
        add_blocker "invalid_token_source" "token source file:<path> needs an absolute safe path" \
          "use generate, env:<VAR> or file:/abs/path; never pass a token value on the command line"
        return 1
      fi
      TOKEN_KIND="file"
      TOKEN_FILE_PATH="$path"
      ;;
    *)
      add_blocker "invalid_token_source" "token source must be generate, env:<VAR> or file:/abs/path" \
        "use --token-source generate (recommended); token values are never accepted on the command line"
      return 1
      ;;
  esac
  return 0
}

validate_ip_into() {
  local raw="$1"
  if [[ ! "$raw" =~ ^[0-9A-Fa-f:.]+$ ]] || [[ "$raw" != *.* && "$raw" != *:* ]]; then
    add_blocker "invalid_expect_ip" "expected IP must be an IPv4 or IPv6 literal" \
      "pass the server public IP with --expect-ip"
    return 1
  fi
  EXPECT_IP="$raw"
  return 0
}

validate_server_into() {
  local raw="$1"
  if [ -z "$raw" ] || [[ ! "$raw" =~ ^[A-Za-z0-9._@-]+$ ]]; then
    add_blocker "invalid_server" "server must be [user@]host with safe characters" \
      "pass e.g. --server root@relay.mydomain.com"
    return 1
  fi
  SERVER_TARGET="$raw"
  return 0
}

validate_token_value() {
  local t="$1"
  [ "${#t}" -ge "$MIN_TOKEN_LEN" ] && [ "${#t}" -le "$MAX_TOKEN_LEN" ] || return 1
  if [[ ! "$t" =~ ^[A-Za-z0-9._~+/=-]+$ ]]; then
    return 1
  fi
  case "$t" in
    CHANGE_ME*|*replaced-at-startup*|*placeholder*|change-me*) return 1 ;;
  esac
  return 0
}

# ---------------------------------------------------------------------------
# Tool / system probes
# ---------------------------------------------------------------------------

have_tool() {
  command -v "$1" >/dev/null 2>&1
}

sha256_hex() {
  local value="$1" out
  if have_tool sha256sum; then
    out=$(printf '%s' "$value" | sha256sum 2>/dev/null)
  elif have_tool shasum; then
    out=$(printf '%s' "$value" | shasum -a 256 2>/dev/null)
  else
    return 127
  fi
  printf '%s' "${out%% *}"
}

generate_token() {
  local tok=""
  if [ -r /dev/urandom ]; then
    tok=$(head -c 32 /dev/urandom 2>/dev/null | od -An -tx1 2>/dev/null | tr -d ' \n')
    if [ "${#tok}" -eq 64 ]; then
      printf '%s' "$tok"
      return 0
    fi
  fi
  if have_tool openssl; then
    tok=$(openssl rand -hex 32 2>/dev/null | tr -d '\r\n')
    if [ "${#tok}" -eq 64 ]; then
      printf '%s' "$tok"
      return 0
    fi
  fi
  return 1
}

render_templates() {
  RENDERED_TOML=""
  RENDERED_COMPOSE=""
  local toml_path="$SCRIPT_DIR/$TOML_FILE_NAME"
  local compose_path="$SCRIPT_DIR/$COMPOSE_FILE_NAME"
  if [ ! -f "$toml_path" ]; then
    add_blocker "template_missing" "missing $TOML_FILE_NAME next to the deploy script" \
      "keep deploy/relay together or stream it with the generated command"
    return 1
  fi
  if [ ! -f "$compose_path" ]; then
    add_blocker "template_missing" "missing $COMPOSE_FILE_NAME next to the deploy script" \
      "keep deploy/relay together or stream it with the generated command"
    return 1
  fi
  local content
  content=$(cat "$toml_path"; printf 'x')
  content="${content%x}"
  case "$content" in
    *"$PLACEHOLDER_DOMAIN"*) ;;
    *)
      add_blocker "template_invalid" "$TOML_FILE_NAME does not contain the expected placeholder domain" \
        "restore deploy/relay/iroh-relay.toml from the repository"
      return 1
      ;;
  esac
  case "$content" in
    *"$PLACEHOLDER_EMAIL"*) ;;
    *)
      add_blocker "template_invalid" "$TOML_FILE_NAME does not contain the expected placeholder email" \
        "restore deploy/relay/iroh-relay.toml from the repository"
      return 1
      ;;
  esac
  content="${content//"$PLACEHOLDER_DOMAIN"/$DOMAIN}"
  content="${content//"$PLACEHOLDER_EMAIL"/$ACME_EMAIL}"
  RENDERED_TOML="$content"
  content=$(cat "$compose_path"; printf 'x')
  RENDERED_COMPOSE="${content%x}"
  return 0
}

file_equals_rendered() {
  local path="$1" expected="$2" actual
  [ -f "$path" ] || return 1
  actual=$(cat "$path"; printf 'x')
  [ "$actual" = "${expected}x" ]
}

# ---------------------------------------------------------------------------
# Preflight (deploy)
# ---------------------------------------------------------------------------

resolve_domain_ips() {
  local domain="$1" out="" rc=0
  RESOLVED_IPS=""
  DNS_TOOL_STATUS=0
  if have_tool getent; then
    out=$(getent ahosts "$domain" 2>/dev/null)
    rc=$?
    if [ "$rc" -eq 127 ]; then
      DNS_TOOL_STATUS=127
      return 0
    fi
    if [ "$rc" -ne 0 ] || [ -z "$out" ]; then
      out=$(getent hosts "$domain" 2>/dev/null)
      rc=$?
      if [ "$rc" -eq 127 ]; then
        DNS_TOOL_STATUS=127
        return 0
      fi
      [ "$rc" -ne 0 ] && out=""
    fi
  elif have_tool dig; then
    out="$(dig +short A "$domain" 2>/dev/null; dig +short AAAA "$domain" 2>/dev/null)"
  else
    DNS_TOOL_STATUS=127
    return 0
  fi
  RESOLVED_IPS=$(printf '%s\n' "$out" | awk 'NF>=1 {print $1}' | grep -E '^[0-9A-Fa-f:.]+$' | grep -v '^$' | sort -u | tr '\n' ' ')
  RESOLVED_IPS="${RESOLVED_IPS% }"
  return 0
}

detect_local_ips() {
  local out=""
  LOCAL_IPS=""
  if [ -n "$EXPECT_IP" ]; then
    LOCAL_IPS="$EXPECT_IP"
    return 0
  fi
  if have_tool ip; then
    out=$(ip -4 -o addr show scope global 2>/dev/null)
    LOCAL_IPS=$(printf '%s\n' "$out" | awk '{for (i = 1; i <= NF; i++) if ($i == "inet") { split($(i + 1), a, "/"); print a[1] }}' | grep -E '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$' | sort -u | tr '\n' ' ')
  fi
  if [ -z "$LOCAL_IPS" ] && have_tool hostname; then
    out=$(hostname -I 2>/dev/null)
    LOCAL_IPS=$(printf '%s\n' "$out" | tr ' ' '\n' | grep -E '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$' | sort -u | tr '\n' ' ')
  fi
  LOCAL_IPS="${LOCAL_IPS% }"
  return 0
}

collect_listening_ports() {
  local proto="$1" out rc
  PORTS_OUT=""
  SS_STATUS=0
  out=$(ss "-H" "-l${proto:0:1}n" 2>/dev/null)
  rc=$?
  if [ "$rc" -eq 127 ]; then
    SS_STATUS=127
    return 0
  fi
  if [ "$rc" -ne 0 ]; then
    return 0
  fi
  PORTS_OUT=$(printf '%s\n' "$out" | awk 'NF>=4 {print $4}' | sed 's/.*://' | grep -E '^[0-9]+$' | sort -un | tr '\n' ' ')
  PORTS_OUT="${PORTS_OUT% }"
  return 0
}

list_contains_word() {
  local list="$1" needle="$2" w
  for w in $list; do
    if [ "$w" = "$needle" ]; then
      return 0
    fi
  done
  return 1
}

docker_info_ok() {
  DOCKER_INFO_STATUS=0
  local out rc
  out=$(docker info 2>/dev/null)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    DOCKER_INFO_STATUS="$rc"
    return 1
  fi
  return 0
}

docker_compose_ok() {
  COMPOSE_STATUS=0
  local out rc
  out=$(docker compose version 2>/dev/null)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    COMPOSE_STATUS="$rc"
    return 1
  fi
  return 0
}

inspect_field() {
  local fmt="$1" target="$2" out
  out=$(docker inspect -f "$fmt" "$target" 2>/dev/null)
  [ $? -ne 0 ] && return 1
  printf '%s' "$(printf '%s' "$out" | tr -d '\r\n')"
  return 0
}

docker_ports_have_binding() {
  local ports_json="$1" key="$2"
  printf '%s' "$ports_json" | grep -Eq "\"${key}\":[[:space:]]*\[[[:space:]]*\{"
}

run_deploy_preflight() {
  # Docker / Compose
  if ! have_tool docker; then
    add_blocker "docker_missing" "docker CLI is not installed or not on PATH" \
      "install Docker Engine (https://docs.docker.com/engine/install/) and retry"
  else
    if ! docker_info_ok; then
      if [ "$DOCKER_INFO_STATUS" -eq 127 ]; then
        add_blocker "docker_missing" "docker CLI is not installed or not on PATH" \
          "install Docker Engine (https://docs.docker.com/engine/install/) and retry"
      else
        add_blocker "docker_unavailable" "Docker daemon is not reachable (docker info exited $DOCKER_INFO_STATUS)" \
          "start the docker service (systemctl enable --now docker) and ensure this user may access it"
      fi
    elif ! docker_compose_ok; then
      if [ "$COMPOSE_STATUS" -eq 127 ]; then
        add_blocker "compose_missing" "docker compose plugin is not installed" \
          "install docker-compose-plugin (apt-get install docker-compose-plugin) and retry"
      else
        add_blocker "compose_missing" "docker compose plugin is not usable (docker compose version exited $COMPOSE_STATUS)" \
          "install or repair docker-compose-plugin, then retry"
      fi
    fi
  fi

  # ss (port preflight)
  collect_listening_ports tcp
  local tcp_ports="$PORTS_OUT"
  if [ "$SS_STATUS" -eq 127 ] || ! have_tool ss; then
    add_blocker "ss_missing" "ss (iproute2) is required for local port precondition checks" \
      "install iproute2 (apt-get install iproute2) and retry"
    SS_STATUS=127
  fi
  collect_listening_ports udp
  local udp_ports="$PORTS_OUT"
  if [ "$SS_STATUS" -eq 127 ]; then
    tcp_ports=""
    udp_ports=""
  fi

  # Existing relay container (idempotency: its own port bindings are expected)
  RELAY_RUNNING=0
  RELAY_PORTS_JSON=""
  CONTAINER_EXISTED=0
  if have_tool docker && docker_info_ok; then
    local running
    if running=$(inspect_field '{{.State.Running}}' "$CONTAINER_NAME"); then
      CONTAINER_EXISTED=1
      if [ "$running" = "true" ]; then
        RELAY_RUNNING=1
        RELAY_PORTS_JSON=$(docker inspect -f '{{json .NetworkSettings.Ports}}' "$CONTAINER_NAME" 2>/dev/null || true)
      fi
    fi
  fi

  # DNS preflight
  resolve_domain_ips "$DOMAIN"
  if [ "$DNS_TOOL_STATUS" -eq 127 ]; then
    add_blocker "dns_tool_missing" "neither getent nor dig is available to verify DNS" \
      "install glibc tools (getent) or bind9-dnsutils (dig), then retry"
  else
    if [ -z "$RESOLVED_IPS" ]; then
      add_blocker "dns_unresolved" "$DOMAIN does not resolve yet" \
        "create an A (and optionally AAAA) DNS record for $DOMAIN pointing at this server's public IP, wait for propagation, then retry"
    else
      detect_local_ips
      if [ -z "$LOCAL_IPS" ]; then
        add_blocker "ip_detection_failed" "could not determine this server's IP address" \
          "install iproute2 or pass --expect-ip <server-public-ip>"
      else
        local matched=0 r l
        for r in $RESOLVED_IPS; do
          for l in $LOCAL_IPS; do
            if [ "$r" = "$l" ]; then
              matched=1
            fi
          done
        done
        if [ "$matched" -ne 1 ]; then
          add_blocker "dns_mismatch" "$DOMAIN resolves to [$RESOLVED_IPS] but this server is [$LOCAL_IPS]" \
            "point the DNS A/AAAA record at this server's public IP and wait for propagation; behind 1:1 NAT pass --expect-ip <public-ip>"
        fi
      fi
    fi
  fi

  # Port preflight
  if [ "$SS_STATUS" -ne 127 ]; then
    local port proto ours
    for port in 80 443; do
      if list_contains_word "$tcp_ports" "$port"; then
        ours=0
        if [ "$RELAY_RUNNING" -eq 1 ] && docker_ports_have_binding "$RELAY_PORTS_JSON" "${port}/tcp"; then
          ours=1
        fi
        if [ "$ours" -ne 1 ]; then
          add_blocker "port_${port}_tcp_busy" "TCP port $port is already in use by another process" \
            "stop the conflicting service (inspect with: ss -ltnp 'sport = :$port'), or choose a dedicated server, then retry"
        fi
      fi
    done
    if list_contains_word "$udp_ports" 7842; then
      ours=0
      if [ "$RELAY_RUNNING" -eq 1 ] && docker_ports_have_binding "$RELAY_PORTS_JSON" "7842/udp"; then
        ours=1
      fi
      if [ "$ours" -ne 1 ]; then
        add_blocker "port_7842_udp_busy" "UDP port 7842 (QUIC address discovery) is already in use by another process" \
          "stop the conflicting service (inspect with: ss -lunp 'sport = :7842'), or choose a dedicated server, then retry"
      fi
    fi
  fi
  return 0
}

# ---------------------------------------------------------------------------
# Token handling
# ---------------------------------------------------------------------------

ENV_STATE="none"        # none | valid | unexpected
ENV_EXISTING_TOKEN=""
RESOLVED_TOKEN=""
ENV_MODE=""

read_env_file_state() {
  local path="$1" raw token_lines nonempty existing
  ENV_STATE="none"
  ENV_EXISTING_TOKEN=""
  [ -f "$path" ] || return 0
  raw=$(cat "$path"; printf 'x')
  raw="${raw%x}"
  token_lines=$(printf '%s\n' "$raw" | grep -c '^IROH_RELAY_ACCESS_TOKEN=' || true)
  nonempty=$(printf '%s\n' "$raw" | grep -c -v '^[[:space:]]*$' || true)
  if [ "$token_lines" -eq 1 ] && [ "$nonempty" -eq 1 ]; then
    existing=$(printf '%s\n' "$raw" | sed -n 's/^IROH_RELAY_ACCESS_TOKEN=//p' | tr -d '\r')
    if validate_token_value "$existing"; then
      ENV_STATE="valid"
      ENV_EXISTING_TOKEN="$existing"
      return 0
    fi
  fi
  ENV_STATE="unexpected"
  return 0
}

resolve_source_token() {
  local candidate="" rc
  RESOLVED_TOKEN=""
  case "$TOKEN_KIND" in
    generate)
      if ! candidate=$(generate_token); then
        add_blocker "token_generation_failed" "could not generate a random token (no /dev/urandom and no openssl)" \
          "install openssl or use --token-source file:/abs/path with a 600 file containing a 32+ character token"
        return 1
      fi
      ;;
    env)
      candidate="${!TOKEN_ENV_NAME:-}"
      if [ -z "$candidate" ]; then
        add_blocker "token_env_missing" "environment variable $TOKEN_ENV_NAME is not set" \
          "export $TOKEN_ENV_NAME before running deploy (prefer sudo --preserve-env=$TOKEN_ENV_NAME) or use --token-source generate"
        return 1
      fi
      ;;
    file)
      if [ ! -f "$TOKEN_FILE_PATH" ]; then
        add_blocker "token_file_missing" "token file does not exist: $TOKEN_FILE_PATH" \
          "create the file on the server with mode 600 and the token value, or use --token-source generate"
        return 1
      fi
      local mode
      mode=$(stat -c %a "$TOKEN_FILE_PATH" 2>/dev/null)
      rc=$?
      if [ "$rc" -ne 0 ] || [ -z "$mode" ]; then
        add_blocker "token_file_unreadable" "could not stat token file permissions: $TOKEN_FILE_PATH" \
          "ensure the file exists and is readable by the deploy user with mode 600"
        return 1
      fi
      if [ "$mode" != "600" ] && [ "$mode" != "400" ]; then
        add_blocker "token_file_permissions" "token file mode is $mode (expected 600): $TOKEN_FILE_PATH" \
          "run: chmod 600 $TOKEN_FILE_PATH"
        return 1
      fi
      candidate=$(cat "$TOKEN_FILE_PATH"; printf 'x')
      candidate="${candidate%x}"
      candidate="${candidate%$'\r'}"
      candidate="${candidate%$'\n'}"
      ;;
  esac
  if ! validate_token_value "$candidate"; then
    add_blocker "token_invalid" "token from $TOKEN_KIND source must be 32-256 characters of [A-Za-z0-9._~+/=-] and not a placeholder" \
      "use 32+ random bytes (openssl rand -hex 32), never reuse the placeholder value"
    return 1
  fi
  RESOLVED_TOKEN="$candidate"
  return 0
}

# ---------------------------------------------------------------------------
# File helpers
# ---------------------------------------------------------------------------

write_file_atomic() {
  local path="$1" content="$2" mode="$3" tmp
  tmp=$(mktemp "$(dirname "$path")/.aether-relay.tmp.XXXXXX") || return 1
  if ! printf '%s' "$content" > "$tmp"; then
    rm -f "$tmp"
    return 1
  fi
  chmod "$mode" "$tmp" 2>/dev/null || true
  if ! mv -f "$tmp" "$path"; then
    rm -f "$tmp"
    return 1
  fi
  return 0
}

backup_file() {
  local path="$1"
  [ -f "$path" ] || return 0
  cp -p "$path" "$path.bak" || return 1
  if [ "$(basename "$path")" = "$ENV_FILE_NAME" ]; then
    chmod 600 "$path.bak" 2>/dev/null || true
  fi
  return 0
}

file_mode() {
  local path="$1" mode
  mode=$(stat -c %a "$path" 2>/dev/null) || return 1
  printf '%s' "$mode"
}

# ---------------------------------------------------------------------------
# Subcommand: command
# ---------------------------------------------------------------------------

cmd_command() {
  local domain_arg="" email_arg="" token_source_arg="generate"
  local stack_arg="$DEFAULT_STACK_DIR" server_arg="" mode_arg="ssh" expect_ip_arg=""
  JSON_OUT=0
  DOMAIN="" ACME_EMAIL="" STACK_DIR="$DEFAULT_STACK_DIR" SERVER_TARGET="" EXPECT_IP=""
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --domain) [ "$#" -ge 2 ] || usage_error "missing value for --domain"; domain_arg="$2"; shift 2 ;;
      --acme-email) [ "$#" -ge 2 ] || usage_error "missing value for --acme-email"; email_arg="$2"; shift 2 ;;
      --token-source) [ "$#" -ge 2 ] || usage_error "missing value for --token-source"; token_source_arg="$2"; shift 2 ;;
      --stack-dir) [ "$#" -ge 2 ] || usage_error "missing value for --stack-dir"; stack_arg="$2"; shift 2 ;;
      --server) [ "$#" -ge 2 ] || usage_error "missing value for --server"; server_arg="$2"; shift 2 ;;
      --mode) [ "$#" -ge 2 ] || usage_error "missing value for --mode"; mode_arg="$2"; shift 2 ;;
      --expect-ip) [ "$#" -ge 2 ] || usage_error "missing value for --expect-ip"; expect_ip_arg="$2"; shift 2 ;;
      --json) JSON_OUT=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage_error "unknown option" ;;
    esac
  done
  if [ -z "$domain_arg" ]; then usage_error "--domain is required"; fi
  if [ -z "$email_arg" ]; then usage_error "--acme-email is required"; fi
  if [ "$mode_arg" != "ssh" ] && [ "$mode_arg" != "local" ]; then
    usage_error "--mode must be ssh or local"
  fi
  validate_domain_into "$domain_arg" || true
  validate_email_into "$email_arg" || true
  validate_token_source_into "$token_source_arg" || true
  validate_stack_dir_into "$stack_arg" || true
  if [ -n "$server_arg" ]; then
    validate_server_into "$server_arg" || true
  fi
  if [ -n "$expect_ip_arg" ]; then
    validate_ip_into "$expect_ip_arg" || true
  fi
  if has_blockers; then
    emit_blockers_and_exit "$JSON_OUT"
  fi
  local kit_dir="$SCRIPT_DIR" cmd
  local deploy_args="deploy --domain $DOMAIN --acme-email $ACME_EMAIL --token-source $TOKEN_SOURCE_RAW --stack-dir $STACK_DIR"
  if [ -n "$EXPECT_IP" ]; then
    deploy_args="$deploy_args --expect-ip $EXPECT_IP"
  fi
  if [ "$mode_arg" = "ssh" ]; then
    local server="$SERVER_TARGET"
    if [ -z "$server" ]; then
      server="root@$DOMAIN"
    fi
    cmd="tar --exclude='.env' --exclude='.env.*' --exclude='$STATE_FILE_NAME' --exclude='*.bak' -C '$kit_dir' -cf - . | ssh -o BatchMode=yes '$server' 'sudo mkdir -p $STACK_DIR && sudo tar -C $STACK_DIR -xf - && sudo bash $STACK_DIR/aether-relay-deploy.sh $deploy_args'"
  else
    cmd="sudo bash '$kit_dir/aether-relay-deploy.sh' $deploy_args"
  fi
  if [ "$JSON_OUT" = "1" ]; then
    printf '{"mode":"%s","domain":"%s","acme_email":"%s","stack_dir":"%s","token_source":"%s","contains_secret":false,"command":"%s"}\n' \
      "$mode_arg" "$DOMAIN" "$ACME_EMAIL" "$STACK_DIR" "$(json_escape "$TOKEN_SOURCE_RAW")" "$(json_escape "$cmd")"
  else
    printf '%s\n' "$cmd"
  fi
  exit 0
}

# ---------------------------------------------------------------------------
# Subcommand: deploy
# ---------------------------------------------------------------------------

cmd_deploy() {
  local domain_arg="" email_arg="" token_source_arg="generate"
  local stack_arg="$DEFAULT_STACK_DIR" expect_ip_arg=""
  JSON_OUT=0
  DOMAIN="" ACME_EMAIL="" STACK_DIR="$DEFAULT_STACK_DIR" EXPECT_IP=""
  RECONFIGURE=0
  ROTATE_TOKEN=0
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --domain) [ "$#" -ge 2 ] || usage_error "missing value for --domain"; domain_arg="$2"; shift 2 ;;
      --acme-email) [ "$#" -ge 2 ] || usage_error "missing value for --acme-email"; email_arg="$2"; shift 2 ;;
      --token-source) [ "$#" -ge 2 ] || usage_error "missing value for --token-source"; token_source_arg="$2"; shift 2 ;;
      --stack-dir) [ "$#" -ge 2 ] || usage_error "missing value for --stack-dir"; stack_arg="$2"; shift 2 ;;
      --expect-ip) [ "$#" -ge 2 ] || usage_error "missing value for --expect-ip"; expect_ip_arg="$2"; shift 2 ;;
      --reconfigure) RECONFIGURE=1; shift ;;
      --rotate-token) ROTATE_TOKEN=1; shift ;;
      --json) JSON_OUT=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage_error "unknown option" ;;
    esac
  done
  if [ -z "$domain_arg" ]; then usage_error "--domain is required"; fi
  if [ -z "$email_arg" ]; then usage_error "--acme-email is required"; fi
  validate_domain_into "$domain_arg" || true
  validate_email_into "$email_arg" || true
  validate_token_source_into "$token_source_arg" || true
  validate_stack_dir_into "$stack_arg" || true
  if [ -n "$expect_ip_arg" ]; then
    validate_ip_into "$expect_ip_arg" || true
  fi
  if has_blockers; then
    emit_blockers_and_exit "$JSON_OUT"
  fi

  render_templates || true
  run_deploy_preflight

  # Existing configuration drift: never overwrite silently.
  local toml_path="$STACK_DIR/$TOML_FILE_NAME"
  local compose_path="$STACK_DIR/$COMPOSE_FILE_NAME"
  local state_path="$STACK_DIR/$STATE_FILE_NAME"
  local env_path="$STACK_DIR/$ENV_FILE_NAME"
  local toml_changed=0 compose_changed=0 state_changed=0
  if [ -f "$toml_path" ]; then
    if [ -n "$RENDERED_TOML" ] && ! file_equals_rendered "$toml_path" "$RENDERED_TOML"; then
      toml_changed=1
      if [ "$RECONFIGURE" -ne 1 ]; then
        add_blocker "existing_config_differs" "$toml_path differs from the rendered parameters; existing configuration was preserved" \
          "review the difference and re-run with --reconfigure to back up the old file as $TOML_FILE_NAME.bak and apply the new parameters"
      fi
    fi
  fi
  if [ -f "$compose_path" ]; then
    if [ -n "$RENDERED_COMPOSE" ] && ! file_equals_rendered "$compose_path" "$RENDERED_COMPOSE"; then
      compose_changed=1
      if [ "$RECONFIGURE" -ne 1 ]; then
        add_blocker "existing_config_differs" "$compose_path differs from the deploy kit template; existing configuration was preserved" \
          "review the difference and re-run with --reconfigure to back up the old file as $COMPOSE_FILE_NAME.bak and apply the template"
      fi
    fi
  fi

  # Token resolution without ever printing or passing the value in argv.
  read_env_file_state "$env_path"
  local env_action="preserved" token_note="preserved"
  local need_new_token=0
  if [ "$ENV_STATE" = "unexpected" ]; then
    if [ "$ROTATE_TOKEN" -eq 1 ]; then
      need_new_token=1
    else
      add_blocker "env_file_unexpected" "$env_path exists but does not contain exactly one valid IROH_RELAY_ACCESS_TOKEN entry" \
        "re-run with --rotate-token to back up the old .env as .env.bak and write a fresh token entry"
    fi
  elif [ "$ENV_STATE" = "valid" ]; then
    if [ "$ROTATE_TOKEN" -eq 1 ]; then
      need_new_token=1
    elif [ "$TOKEN_KIND" = "generate" ]; then
      ENV_EXISTING_TOKEN="$ENV_EXISTING_TOKEN"
      token_note="preserved"
    else
      resolve_source_token || true
      if [ -n "$RESOLVED_TOKEN" ] && [ "$RESOLVED_TOKEN" != "$ENV_EXISTING_TOKEN" ]; then
        add_blocker "token_conflict" "token from $TOKEN_KIND source differs from the existing .env token; existing configuration was preserved" \
          "use the existing token source, or re-run with --rotate-token to back up .env and replace the token"
        RESOLVED_TOKEN=""
      fi
    fi
  else
    need_new_token=1
  fi
  if [ "$need_new_token" -eq 1 ]; then
    resolve_source_token || true
    if [ "$ENV_STATE" = "valid" ]; then
      if [ "$RESOLVED_TOKEN" = "$ENV_EXISTING_TOKEN" ] && [ -n "$RESOLVED_TOKEN" ]; then
        env_action="preserved"
        token_note="preserved"
      else
        env_action="rotated"
        token_note="rotated"
      fi
    elif [ "$ENV_STATE" = "unexpected" ]; then
      env_action="rotated"
      token_note="rotated"
    else
      env_action="written"
      token_note="generated"
      if [ "$TOKEN_KIND" != "generate" ]; then
        token_note="written"
      fi
    fi
  fi

  # State file content (deterministic; no secrets).
  local state_content
  state_content=$(printf '{\n  "schema": "aether-relay-deploy/v1",\n  "domain": "%s",\n  "acme_email": "%s",\n  "stack_dir": "%s",\n  "image": "%s",\n  "token_source": "%s"\n}\n' \
    "$DOMAIN" "$ACME_EMAIL" "$STACK_DIR" "$IMAGE" "$TOKEN_KIND")
  if [ -f "$state_path" ]; then
    if ! file_equals_rendered "$state_path" "$state_content"; then
      state_changed=1
    fi
  else
    state_changed=1
  fi

  if has_blockers; then
    emit_blockers_and_exit "$JSON_OUT"
  fi

  # Ensure token available before writing anything.
  local active_token=""
  if [ "$need_new_token" -eq 1 ]; then
    if [ -z "$RESOLVED_TOKEN" ]; then
      add_blocker "token_unavailable" "no relay token could be resolved" \
        "use --token-source generate or provide a valid 32+ character token"
      emit_blockers_and_exit "$JSON_OUT"
    fi
    active_token="$RESOLVED_TOKEN"
  else
    active_token="$ENV_EXISTING_TOKEN"
  fi

  # Apply files.
  if ! mkdir -p "$STACK_DIR"; then
    printf 'ERROR %s: cannot create stack directory %s\n' "$PROG" "$STACK_DIR" >&2
    exit 1
  fi
  local config_written=0
  if [ ! -f "$toml_path" ] || [ "$toml_changed" -eq 1 ]; then
    if [ -f "$toml_path" ]; then backup_file "$toml_path" || { printf 'ERROR %s: failed to back up %s\n' "$PROG" "$toml_path" >&2; exit 1; }; fi
    write_file_atomic "$toml_path" "$RENDERED_TOML" 644 || { printf 'ERROR %s: failed to write %s\n' "$PROG" "$toml_path" >&2; exit 1; }
    config_written=1
  fi
  if [ ! -f "$compose_path" ] || [ "$compose_changed" -eq 1 ]; then
    if [ -f "$compose_path" ]; then backup_file "$compose_path" || { printf 'ERROR %s: failed to back up %s\n' "$PROG" "$compose_path" >&2; exit 1; }; fi
    write_file_atomic "$compose_path" "$RENDERED_COMPOSE" 644 || { printf 'ERROR %s: failed to write %s\n' "$PROG" "$compose_path" >&2; exit 1; }
    config_written=1
  fi
  local env_written=0
  local desired_env="IROH_RELAY_ACCESS_TOKEN=$active_token"$'\n'
  if [ "$need_new_token" -eq 1 ]; then
    if [ -f "$env_path" ]; then backup_file "$env_path" || { printf 'ERROR %s: failed to back up %s\n' "$PROG" "$env_path" >&2; exit 1; }; fi
    if ! ( umask 077; write_file_atomic "$env_path" "$desired_env" 600 ); then
      printf 'ERROR %s: failed to write %s\n' "$PROG" "$env_path" >&2
      exit 1
    fi
    env_written=1
  else
    # Existing token preserved; make sure the file contains exactly that entry and is 600.
    if [ -f "$env_path" ]; then
      local current_mode
      current_mode=$(file_mode "$env_path" || true)
      if [ "$current_mode" != "600" ]; then
        chmod 600 "$env_path" 2>/dev/null || { printf 'ERROR %s: failed to chmod 600 %s\n' "$PROG" "$env_path" >&2; exit 1; }
      fi
    fi
  fi
  if [ ! -f "$state_path" ] || [ "$state_changed" -eq 1 ]; then
    write_file_atomic "$state_path" "$state_content" 644 || { printf 'ERROR %s: failed to write %s\n' "$PROG" "$state_path" >&2; exit 1; }
  fi

  # Start/reconcile the single compose service. Compose reads the token from .env; it is
  # never passed on the docker command line.
  local compose_log rc
  compose_log=$(cd "$STACK_DIR" && docker compose --project-name "$COMPOSE_PROJECT" --env-file "$ENV_FILE_NAME" -f "$COMPOSE_FILE_NAME" up -d 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    compose_log=$(redact_value "$compose_log" "$active_token")
    printf 'ERROR %s: docker compose up failed (exit %s)\n' "$PROG" "$rc" >&2
    printf '%s\n' "$compose_log" >&2
    printf 'remediation: inspect locally with: cd %s && docker compose ps && docker compose logs --tail=100\n' "$STACK_DIR" >&2
    exit 1
  fi

  local status="deployed"
  if [ "$config_written" -eq 0 ] && [ "$env_written" -eq 0 ] && [ "$state_changed" -eq 0 ] && [ "$CONTAINER_EXISTED" -eq 1 ] && [ "$RELAY_RUNNING" -eq 1 ]; then
    status="unchanged"
  fi
  if [ "$JSON_OUT" = "1" ]; then
    printf '{"status":"%s","domain":"%s","acme_email":"%s","stack_dir":"%s","image":"%s","config":"%s","env":"%s","token":"%s","container":"%s"}\n' \
      "$status" "$DOMAIN" "$ACME_EMAIL" "$STACK_DIR" "$IMAGE" \
      "$([ "$config_written" -eq 1 ] && echo written || echo unchanged)" \
      "$env_action" "$token_note" "$CONTAINER_NAME"
  else
    printf 'status: %s\n' "$status"
    printf 'domain: %s\n' "$DOMAIN"
    printf 'acme_email: %s\n' "$ACME_EMAIL"
    printf 'stack_dir: %s\n' "$STACK_DIR"
    printf 'config: %s\n' "$([ "$config_written" -eq 1 ] && echo written || echo unchanged)"
    printf 'env: %s (token value never printed)\n' "$env_action"
    printf 'container: %s (project %s, image %s)\n' "$CONTAINER_NAME" "$COMPOSE_PROJECT" "$IMAGE"
    printf 'next: sudo bash %s/aether-relay-deploy.sh health --stack-dir %s\n' "$STACK_DIR" "$STACK_DIR"
  fi
  exit 0
}

# ---------------------------------------------------------------------------
# Subcommand: health
# ---------------------------------------------------------------------------

CHECK_NAMES=()
CHECK_STATUSES=()
CHECK_CODES=()
CHECK_DETAILS=()
HEALTH_FAILURES=0
HEALTH_PASSED=0

check_pass() {
  CHECK_NAMES+=("$1")
  CHECK_STATUSES+=("pass")
  CHECK_CODES+=("ok")
  CHECK_DETAILS+=("$2")
  HEALTH_PASSED=$((HEALTH_PASSED + 1))
}

check_fail() {
  CHECK_NAMES+=("$1")
  CHECK_STATUSES+=("fail")
  CHECK_CODES+=("$2")
  CHECK_DETAILS+=("$3")
  HEALTH_FAILURES=$((HEALTH_FAILURES + 1))
}

emit_health_and_exit() {
  local json="$1" domain="$2" stack="$3"
  local total=$((HEALTH_PASSED + HEALTH_FAILURES))
  local status="healthy"
  if [ "$HEALTH_FAILURES" -gt 0 ]; then status="unhealthy"; fi
  local i
  if [ "$json" = "1" ]; then
    printf '{"status":"%s","domain":"%s","stack_dir":"%s","passed":%s,"failed":%s,"total":%s,"checks":[' \
      "$status" "$(json_escape "$domain")" "$(json_escape "$stack")" "$HEALTH_PASSED" "$HEALTH_FAILURES" "$total"
    for i in "${!CHECK_NAMES[@]}"; do
      if [ "$i" -gt 0 ]; then printf ','; fi
      printf '{"name":"%s","status":"%s","code":"%s","detail":"%s"}' \
        "$(json_escape "${CHECK_NAMES[$i]}")" "${CHECK_STATUSES[$i]}" \
        "$(json_escape "${CHECK_CODES[$i]}")" "$(json_escape "${CHECK_DETAILS[$i]}")"
    done
    printf ']}\n'
  else
    for i in "${!CHECK_NAMES[@]}"; do
      printf '%s %s [%s]: %s\n' \
        "$([ "${CHECK_STATUSES[$i]}" = "pass" ] && echo PASS || echo FAIL)" \
        "${CHECK_NAMES[$i]}" "${CHECK_CODES[$i]}" "${CHECK_DETAILS[$i]}"
    done
    printf 'RESULT: %s (%s/%s checks passed, domain=%s, stack=%s)\n' \
      "$([ "$HEALTH_FAILURES" -eq 0 ] && echo HEALTHY || echo UNHEALTHY)" \
      "$HEALTH_PASSED" "$total" "$domain" "$stack"
  fi
  if [ "$HEALTH_FAILURES" -gt 0 ]; then
    exit 1
  fi
  exit 0
}

san_matches_domain() {
  local san_output="$1" domain="$2" token entry rest
  while IFS= read -r token; do
    entry="${token#DNS:}"
    if [ "$entry" = "$domain" ]; then
      return 0
    fi
    case "$entry" in
      \*.*)
        rest="${domain#*.}"
        if [ "$rest" = "${entry#\*.}" ] && [ "$rest" != "$domain" ]; then
          return 0
        fi
        ;;
    esac
  done < <(printf '%s\n' "$san_output" | tr ',' '\n' | grep -o 'DNS:[^[:space:],]*')
  return 1
}

cmd_health() {
  local stack_arg="$DEFAULT_STACK_DIR" domain_override=""
  JSON_OUT=0
  STACK_DIR="$DEFAULT_STACK_DIR" DOMAIN="" ACME_EMAIL="" EXPECT_IP=""
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --stack-dir) [ "$#" -ge 2 ] || usage_error "missing value for --stack-dir"; stack_arg="$2"; shift 2 ;;
      --domain) [ "$#" -ge 2 ] || usage_error "missing value for --domain"; domain_override="$2"; shift 2 ;;
      --json) JSON_OUT=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) usage_error "unknown option" ;;
    esac
  done
  validate_stack_dir_into "$stack_arg" || true
  if [ -n "$domain_override" ]; then
    validate_domain_into "$domain_override" || true
  fi
  if has_blockers; then
    emit_blockers_and_exit "$JSON_OUT"
  fi

  local toml_path="$STACK_DIR/$TOML_FILE_NAME"
  local compose_path="$STACK_DIR/$COMPOSE_FILE_NAME"
  local env_path="$STACK_DIR/$ENV_FILE_NAME"
  local state_path="$STACK_DIR/$STATE_FILE_NAME"

  # 1) stack files and state metadata
  local missing=()
  [ -d "$STACK_DIR" ] || missing+=("stack_dir")
  [ -f "$toml_path" ] || missing+=("$TOML_FILE_NAME")
  [ -f "$compose_path" ] || missing+=("$COMPOSE_FILE_NAME")
  [ -f "$env_path" ] || missing+=("$ENV_FILE_NAME")
  [ -f "$state_path" ] || missing+=("$STATE_FILE_NAME")
  local state_ok=0
  local state_domain="" state_email=""
  if [ -f "$state_path" ]; then
    state_domain=$(sed -n 's/^[[:space:]]*"domain":[[:space:]]*"\([^"]*\)".*/\1/p' "$state_path" | head -n 1)
    state_email=$(sed -n 's/^[[:space:]]*"acme_email":[[:space:]]*"\([^"]*\)".*/\1/p' "$state_path" | head -n 1)
    if [ -n "$state_domain" ] && [ -n "$state_email" ]; then
      state_ok=1
    fi
  fi
  local effective_domain="${DOMAIN:-$state_domain}"
  local effective_email="$state_email"
  if [ -n "$state_domain" ]; then
    effective_domain="$state_domain"
    if [ -n "$DOMAIN" ] && [ "$DOMAIN" != "$state_domain" ]; then
      effective_domain="$DOMAIN"
    fi
  fi
  if [ -n "$ACME_EMAIL" ]; then
    effective_email="$ACME_EMAIL"
  fi
  if [ "${#missing[@]}" -gt 0 ]; then
    check_fail "stack_files" "stack_incomplete" "missing: ${missing[*]}; remediation: run deploy first or check --stack-dir"
  elif [ "$state_ok" -ne 1 ]; then
    check_fail "stack_files" "state_invalid" "$state_path is malformed; remediation: re-run deploy"
  else
    check_pass "stack_files" "expected files present and state metadata readable"
  fi
  if [ -z "$effective_domain" ]; then
    check_fail "config" "domain_unknown" "relay domain is unknown (state unavailable); pass --domain or re-run deploy"
  fi
  local domain="${effective_domain:-}"
  local email="${effective_email:-}"

  # 2) config content
  local config_issues=()
  local config_has_access=0
  if [ -f "$toml_path" ]; then
    local toml_content
    toml_content=$(cat "$toml_path")
    if [ -z "$domain" ]; then
      config_issues+=("domain")
    else
      case "$toml_content" in
        *"relay_urls = [\"https://$domain/\"]"*) ;;
        *) config_issues+=("relay_urls") ;;
      esac
      case "$toml_content" in
        *"hostname = [\"$domain\"]"*) ;;
        *) config_issues+=("hostname") ;;
      esac
    fi
    if [ -z "$email" ]; then
      config_issues+=("acme_email")
    else
      case "$toml_content" in
        *"contact = \"$email\""*) ;;
        *) config_issues+=("acme_contact") ;;
      esac
    fi
    case "$toml_content" in *"enable_relay = true"*) ;; *) config_issues+=("enable_relay") ;; esac
    case "$toml_content" in *"enable_quic_addr_discovery = true"*) ;; *) config_issues+=("quic_discovery") ;; esac
    case "$toml_content" in *"https_bind_addr = \"[::]:443\""*) ;; *) config_issues+=("https_bind") ;; esac
    case "$toml_content" in *"quic_bind_addr = \"[::]:7842\""*) ;; *) config_issues+=("quic_bind") ;; esac
    case "$toml_content" in *"cert_mode = \"LetsEncrypt\""*) ;; *) config_issues+=("cert_mode") ;; esac
    if grep -Eq '^[[:space:]]*shared_token[[:space:]]*=[[:space:]]*\[[^]]*[^][:space:]][^]]*\]' "$toml_path" 2>/dev/null; then
      config_has_access=1
    fi
    if grep -Eq '^[[:space:]]*allowlist[[:space:]]*=[[:space:]]*\[[^]]*[^][:space:]][^]]*\]' "$toml_path" 2>/dev/null; then
      config_has_access=1
    fi
    if [ "$config_has_access" -ne 1 ]; then
      config_issues+=("access_control")
    fi
    if [ "${#config_issues[@]}" -eq 0 ]; then
      check_pass "config" "rendered config matches domain/email, relay+QAD+TLS binds, access control enabled"
    else
      check_fail "config" "config_invalid" "config mismatches: ${config_issues[*]}; remediation: re-run deploy with the intended parameters or --reconfigure"
    fi
  else
    check_fail "config" "config_missing" "$toml_path is missing; remediation: run deploy"
  fi

  # 3) .env permissions and token shape
  local env_token_valid=0
  if [ -f "$env_path" ]; then
    local mode
    if mode=$(file_mode "$env_path"); then
      if [ "$mode" = "600" ] || [ "$mode" = "400" ]; then
        check_pass "env_permissions" "mode is $mode"
      else
        check_fail "env_permissions" "env_permissions" "$env_path mode is $mode (expected 600); remediation: chmod 600 $env_path"
      fi
    else
      check_fail "env_permissions" "stat_unavailable" "could not read mode of $env_path; remediation: install coreutils stat"
    fi
    read_env_file_state "$env_path"
    if [ "$ENV_STATE" = "valid" ]; then
      env_token_valid=1
      check_pass "env_token" "token is present, 32+ chars, and not a placeholder (value not displayed)"
    else
      check_fail "env_token" "env_token_invalid" ".env must contain exactly one valid IROH_RELAY_ACCESS_TOKEN entry; remediation: re-run deploy --rotate-token"
    fi
  else
    check_fail "env_token" "env_missing" "$env_path is missing; remediation: run deploy"
  fi

  # 4) container checks
  local container_token_match=0
  local container_ids="" container_count=0
  local container_available=0
  if ! have_tool docker; then
    check_fail "container_state" "docker_missing" "docker CLI is unavailable; remediation: install Docker Engine"
  else
    local info_out info_rc
    info_out=$(docker info 2>/dev/null)
    info_rc=$?
    if [ "$info_rc" -ne 0 ]; then
      if [ "$info_rc" -eq 127 ]; then
        check_fail "container_state" "docker_missing" "docker CLI is unavailable; remediation: install Docker Engine"
      else
        check_fail "container_state" "docker_unavailable" "Docker daemon is not reachable (exit $info_rc); remediation: start docker service"
      fi
    else
      container_ids=$(docker ps -aq --filter "label=com.docker.compose.project=$COMPOSE_PROJECT" 2>/dev/null | tr -d '\r' | grep -v '^$' || true)
      if [ -z "$container_ids" ]; then
        container_count=0
      else
        container_count=$(printf '%s\n' "$container_ids" | wc -l | tr -d ' ')
      fi
      if [ "$container_count" -ne 1 ]; then
        check_fail "container_count" "container_count" "expected 1 container for compose project $COMPOSE_PROJECT, found $container_count; remediation: inspect docker ps -a and re-run deploy (compose reconciles a single container)"
      else
        container_available=1
        local cid
        cid=$(printf '%s\n' "$container_ids" | head -n 1)
        local running status name image
        running=$(inspect_field '{{.State.Running}}' "$cid" || true)
        status=$(inspect_field '{{.State.Status}}' "$cid" || true)
        name=$(inspect_field '{{.Name}}' "$cid" || true)
        image=$(inspect_field '{{.Config.Image}}' "$cid" || true)
        check_pass "container_count" "exactly 1 container in compose project $COMPOSE_PROJECT"
        if [ "$running" = "true" ] && [ "$status" = "running" ]; then
          check_pass "container_state" "container $name is running"
        else
          check_fail "container_state" "container_not_running" "container $name state=$status running=$running; remediation: inspect docker compose logs and re-run deploy"
        fi
        if [ "$name" = "/$CONTAINER_NAME" ] || [ "$name" = "$CONTAINER_NAME" ]; then
          :
        else
          check_fail "container_name" "container_name_mismatch" "container name is '$name' (expected $CONTAINER_NAME); remediation: remove duplicate/legacy containers and re-run deploy"
        fi
        if [ "$image" = "$IMAGE" ]; then
          :
        else
          check_fail "container_image" "container_image_mismatch" "container image is '$image' (expected $IMAGE); remediation: reconcile compose file and re-run deploy"
        fi
        local ports_json
        ports_json=$(docker inspect -f '{{json .NetworkSettings.Ports}}' "$cid" 2>/dev/null | tr -d '\r\n' || true)
        local missing_bindings=()
        docker_ports_have_binding "$ports_json" "80/tcp" || missing_bindings+=("80/tcp")
        docker_ports_have_binding "$ports_json" "443/tcp" || missing_bindings+=("443/tcp")
        docker_ports_have_binding "$ports_json" "7842/udp" || missing_bindings+=("7842/udp")
        if [ "${#missing_bindings[@]}" -eq 0 ]; then
          check_pass "container_ports" "container publishes 80/tcp, 443/tcp and 7842/udp"
        else
          check_fail "container_ports" "container_ports_missing" "missing port bindings: ${missing_bindings[*]}; remediation: re-create container from docker-compose.yml"
        fi
        local env_out env_token=""
        env_out=$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$cid" 2>/dev/null | tr -d '\r' || true)
        if printf '%s\n' "$env_out" | grep -q '^IROH_RELAY_ACCESS_TOKEN='; then
          env_token=$(printf '%s\n' "$env_out" | sed -n 's/^IROH_RELAY_ACCESS_TOKEN=//p' | head -n 1)
        fi
        if [ -z "$env_token" ]; then
          check_fail "container_token" "container_token_missing" "container has no IROH_RELAY_ACCESS_TOKEN; remediation: re-run deploy so compose loads .env"
        elif [ "$env_token_valid" -ne 1 ]; then
          check_fail "container_token" "container_token_unverifiable" "container token cannot be compared because .env token is invalid/missing"
        else
          local h1 h2
          h1=$(sha256_hex "$env_token" || true)
          h2=$(sha256_hex "$ENV_EXISTING_TOKEN" || true)
          if [ -n "$h1" ] && [ "$h1" = "$h2" ]; then
            container_token_match=1
            check_pass "container_token" "container env token matches .env token (hash match; value not displayed)"
          else
            check_fail "container_token" "container_token_mismatch" "container env token does not match .env token; remediation: re-run deploy (compose recreates the container from .env)"
          fi
        fi
      fi
    fi
  fi

  # 5) listening ports
  collect_listening_ports tcp
  if [ "$SS_STATUS" -eq 127 ] || ! have_tool ss; then
    check_fail "ports_listening" "ss_missing" "ss (iproute2) unavailable; remediation: install iproute2"
  else
    local tcp_ports="$PORTS_OUT" udp_ports=""
    collect_listening_ports udp
    udp_ports="$PORTS_OUT"
    local missing_ports=()
    list_contains_word "$tcp_ports" 80 || missing_ports+=("80/tcp")
    list_contains_word "$tcp_ports" 443 || missing_ports+=("443/tcp")
    list_contains_word "$udp_ports" 7842 || missing_ports+=("7842/udp")
    if [ "${#missing_ports[@]}" -eq 0 ]; then
      check_pass "ports_listening" "80/tcp, 443/tcp and 7842/udp are listening locally (external firewall/security-group rules are not verifiable here)"
    else
      check_fail "ports_listening" "ports_not_listening" "not listening: ${missing_ports[*]}; remediation: check container logs; ensure OS firewall/security group allows 80/tcp, 443/tcp and 7842/udp"
    fi
  fi

  # 6) TLS certificate
  local tls_ok=0
  if ! have_tool openssl; then
    check_fail "tls_handshake" "openssl_missing" "openssl CLI unavailable; remediation: install openssl"
  elif [ -z "$domain" ]; then
    check_fail "tls_handshake" "domain_unknown" "cannot verify TLS certificate without a known domain"
  else
    local s_rc x_rc
    openssl s_client -connect 127.0.0.1:443 -servername "$domain" -verify_return_error -verify_hostname "$domain" </dev/null >/dev/null 2>&1
    s_rc=$?
    if [ "$s_rc" -eq 0 ]; then
      check_pass "tls_handshake" "TLS chain and hostname verified for $domain on 127.0.0.1:443"
    else
      check_fail "tls_handshake" "tls_handshake_failed" "TLS handshake/certificate verification failed for $domain (exit $s_rc); remediation: confirm DNS points here and Let's Encrypt ACME on 80/tcp completed; check container logs"
    fi
    local cert_out
    cert_out=$(openssl s_client -connect 127.0.0.1:443 -servername "$domain" </dev/null 2>/dev/null | openssl x509 -noout -checkend "$TLS_MIN_VALID_SECONDS" -ext subjectAltName 2>/dev/null)
    x_rc=$?
    if [ "$x_rc" -ne 0 ]; then
      check_fail "tls_certificate" "tls_certificate_invalid" "certificate missing, unparsable, or expiring within 7 days; remediation: inspect certificate volume and let iroh-relay renew it"
    elif ! san_matches_domain "$cert_out" "$domain"; then
      check_fail "tls_certificate" "tls_san_mismatch" "certificate SAN/CN does not match $domain; remediation: check [tls].hostname and cert_dir/renewal"
    else
      tls_ok=1
      check_pass "tls_certificate" "certificate is valid for 7+ days and SAN matches $domain"
    fi
  fi

  # 7) HTTP shape of the relay endpoint (never a standalone health criterion)
  local curl_ok=0
  local relay_endpoint_ok=0
  if ! have_tool curl; then
    check_fail "http_ping" "curl_missing" "curl CLI unavailable; remediation: install curl"
  elif [ -z "$domain" ]; then
    check_fail "http_ping" "domain_unknown" "cannot probe HTTPS endpoint without a known domain"
  else
    local ping_code ping_rc relay_code relay_rc
    ping_code=$(curl -sS --max-time 10 --resolve "$domain:443:127.0.0.1" -o /dev/null -w '%{http_code}' "https://$domain/ping" 2>/dev/null)
    ping_rc=$?
    ping_code=$(printf '%s' "$ping_code" | tr -d '\r\n')
    if [ "$ping_rc" -eq 0 ] && { [ "$ping_code" = "200" ] || [ "$ping_code" = "204" ]; }; then
      check_pass "http_ping" "GET /ping returned HTTP $ping_code"
    else
      check_fail "http_ping" "http_ping_failed" "GET /ping failed (exit $ping_rc, HTTP ${ping_code:-000}); remediation: check container/ports/TLS; HTTP 200 alone is never treated as healthy"
    fi
    relay_code=$(curl -sS --max-time 10 --resolve "$domain:443:127.0.0.1" -o /dev/null -w '%{http_code}' "https://$domain/relay" 2>/dev/null)
    relay_rc=$?
    relay_code=$(printf '%s' "$relay_code" | tr -d '\r\n')
    if [ "$relay_rc" -eq 0 ] && [ "$relay_code" = "400" ]; then
      relay_endpoint_ok=1
      check_pass "relay_endpoint" "plain GET /relay returned HTTP 400 (iroh-relay rejects non-upgrade requests)"
    elif [ "$relay_code" = "200" ]; then
      check_fail "relay_endpoint" "relay_endpoint_mismatch" "plain GET /relay returned HTTP 200; expected iroh-relay 400 — port 443 is likely served by another application; remediation: fix reverse proxy/listener"
    else
      check_fail "relay_endpoint" "relay_endpoint_unavailable" "plain GET /relay returned HTTP ${relay_code:-000} (exit $relay_rc); remediation: check relay container and 443 listener"
    fi
  fi

  # 8) access-control wiring summary
  if [ "$config_has_access" -eq 1 ] && [ "$env_token_valid" -eq 1 ] && [ "$container_token_match" -eq 1 ] && [ "$relay_endpoint_ok" -eq 1 ]; then
    check_pass "auth_control" "access control configured; 600 .env token matches container env (hash); /relay is the relay endpoint (protocol-level token rejection is covered by relay_probe, not this check)"
  else
    local auth_missing=()
    [ "$config_has_access" -eq 1 ] || auth_missing+=("access_control_config")
    [ "$env_token_valid" -eq 1 ] || auth_missing+=("env_token")
    [ "$container_token_match" -eq 1 ] || auth_missing+=("container_token_match")
    [ "$relay_endpoint_ok" -eq 1 ] || auth_missing+=("relay_endpoint")
    check_fail "auth_control" "auth_control_incomplete" "missing/unverified: ${auth_missing[*]}; remediation: fix the failing checks above and re-run deploy/health"
  fi

  # reserved: tls_ok retained for clarity in future checks
  : "${tls_ok:=0}"
  emit_health_and_exit "$JSON_OUT" "$domain" "$STACK_DIR"
}

# ---------------------------------------------------------------------------
# Entrypoint
# ---------------------------------------------------------------------------

main() {
  if [ "$#" -lt 1 ]; then
    usage
    exit 2
  fi
  local sub="$1"
  shift
  case "$sub" in
    command|plan) cmd_command "$@" ;;
    deploy) cmd_deploy "$@" ;;
    health) cmd_health "$@" ;;
    -h|--help|help) usage; exit 0 ;;
    *) usage_error "unknown subcommand" ;;
  esac
}

main "$@"
