#!/usr/bin/env bash
# Contract test of the word-time and subtitle routes. It prints the status and the start of the body of each request.
#
#   HUB=http://host:8780 KEY=<class-1 key> PT_WAV=clip.wav tests/e2e/contract_m2.sh
#
# It exits with 1 when a status differs from the expected one.
set -u
HUB=${HUB:?set HUB}
KEY=${KEY:?set KEY}
PT_WAV=${PT_WAV:?set PT_WAV}
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
fail=0
T="$HUB/v1/audio/transcriptions"
COHERE=${COHERE:-cohere-transcribe-2.0}
PARAKEET=${PARAKEET:-parakeet-tdt-0.6b-v3}

# post EXPECTED_STATUS LABEL CURL_ARGS...  (the Bearer key is added)
post() {
  local want=$1 label=$2; shift 2
  local code
  code=$(timeout 300 curl -s -m 280 -o "$W/body" -w '%{http_code}' -H "Authorization: Bearer $KEY" "$@")
  printf '\n--- %s (expect %s)\nstatus %s\n%s\n' "$label" "$want" "$code" "$(head -c 420 "$W/body")"
  [ "$code" = "$want" ] || { echo "MISMATCH"; fail=1; }
}

post 200 "models list has the STT models" -X GET "$HUB/v1/models"
grep -q "$COHERE" "$W/body" || { echo "MISMATCH: no $COHERE in /v1/models"; fail=1; }
post 200 "Cohere + timestamp_granularities[]=word" -F file=@"$PT_WAV" -F model="$COHERE" -F language=pt \
  -F response_format=verbose_json -F 'timestamp_granularities[]=word' "$T"
grep -q '"words"' "$W/body" || { echo "MISMATCH: no words in the answer"; fail=1; }
post 200 "Cohere, srt" -F file=@"$PT_WAV" -F model="$COHERE" -F language=pt -F response_format=srt "$T"
grep -q -- '-->' "$W/body" || { echo "MISMATCH: no cue time in the srt"; fail=1; }
post 200 "Cohere, vtt" -F file=@"$PT_WAV" -F model="$COHERE" -F language=pt -F response_format=vtt "$T"
post 200 "Parakeet, vtt (one cue from the engine segment)" -F file=@"$PT_WAV" -F model="$PARAKEET" -F response_format=vtt "$T"
# The aligner routes are gone.
post 404 "/v1/audio/alignments is gone" -F file=@"$PT_WAV" -F text="Cancela o timer" -F language=pt "$HUB/v1/audio/alignments"
post 404 "/align is gone" -F file=@"$PT_WAV" "$HUB/align"
[ $fail = 0 ] && echo "RESULT PASS" || echo "RESULT FAIL"
exit $fail
