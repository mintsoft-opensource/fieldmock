#!/usr/bin/env bash
# 다른 사람이 만든 클라이언트로 기기를 읽고 쓴다. 실행: tests/interop/run.sh target/debug/fieldmock [이름...]
# 건너뛴 검사도 실패로 본다.
set -u
cd "$(dirname "$0")/../.."
binary=$1
shift
failed=()
export PYTHONUTF8=1

check() { # 이름 파이썬버전 [패키지...]
  local name=$1 python=$2 with=() log status try
  shift 2
  for package in "$@"; do with+=(--with "$package"); done
  [[ ${OS:-} == Windows_NT ]] && with+=(--with pywinpty==3.1.2)
  if ((${#only[@]})) && [[ ! " ${only[*]} " == *" $name "* ]]; then return; fi
  for try in 1 2 3; do
    log=$(uv run -q --no-project --python "$python" ${with[@]+"${with[@]}"} python "tests/interop/$name.py" "$binary" 2>&1)
    status=$?
    # 패키지를 내려받지 못한 것은 검사의 실패가 아니다
    if [[ $status -eq 0 || $log != *"Failed to fetch"* ]]; then break; fi
    sleep $((try * 20))
  done
  if [[ $status -ne 0 || $log == *skipped* ]]; then
    printf 'FAIL %s\n%s\n' "$name" "$(tail -60 <<<"$log")"
    failed+=("$name")
  else
    printf 'ok   %s %s\n' "$name" "$*"
  fi
}

only=("$@")
check modbus_serial 3.13 pymodbus==3.17.0
check faults 3.13 pymodbus==3.17.0
check excel 3.13 openpyxl==3.1.5 xlwt==1.3.0 odfpy==1.4.1
check modbus_ascii_client 3.13 pymodbus==3.17.0 pyyaml==6.0.3
check sunspec 3.13 pysunspec2==1.3.8 pyyaml==6.0.3
check sunspec_storage 3.13 pysunspec2==1.3.8 pyyaml==6.0.3
check s7 3.12 python-snap7==2.0.2
check s7_client 3.12 python-snap7==2.0.2 pyyaml==6.0.3
# 윈도우의 pyads 는 TwinCAT 이 까는 TcAdsDll.dll 없이는 돌지 않는다
if [[ ${OS:-} != Windows_NT ]]; then
  check ads 3.13 pyads==3.6.0
  check ads_client 3.13 pyads==3.6.0 pyyaml==6.0.3
fi
check mc 3.13 pymcprotocol==0.3.0
check fins 3.13 fins==1.0.5
check enip 3.13 pylogix==1.1.8 pycomm3==1.2.16
check enip_client 3.13 cpppo==6.1.0 pyyaml==6.0.3
check iec104 3.13 c104==3.0.1
check iec104_client 3.13 c104==3.0.1 pyyaml==6.0.3
check dnp3 3.13 dnp3py==0.6.0
check dnp3_client 3.13 dnp3py==0.6.0 pyyaml==6.0.3
check iec61850 3.13 py61850==0.6.0
# 맥용 패키지가 없는 서버라 빌드해 둔 폴더를 알려 줄 때만 확인한다
[[ -n ${LIBIEC61850_SERVERS:-} ]] && check iec61850_client 3.13 pyyaml==6.0.3
check bacnet 3.13 bacpypes3==0.2.2
check bacnet_client 3.13 bacpypes3==0.2.2 pyyaml==6.0.3
check opcua 3.13 asyncua==3.0.1
check opcua_client 3.13 asyncua==3.0.1 pyyaml==6.0.3
check dds 3.13 cyclonedds==11.1.1
check dds_client 3.13 cyclonedds==11.1.1 pyyaml==6.0.3
check mqtt 3.13 paho-mqtt==2.1.0 amqtt==0.12.2
check mqtt_client 3.13 paho-mqtt==2.1.0 amqtt==0.12.2 pyyaml==6.0.3
check sparkplug 3.10 mqtt-spb-wrapper==2.1.2
check sparkplug 3.13 pysparkplug==0.6.1 amqtt==0.12.2
check sparkplug_client 3.13 pysparkplug==0.6.1 amqtt==0.12.2 pyyaml==6.0.3
check coap 3.13 aiocoap==0.4.18
check coap_client 3.13 aiocoap==0.4.18 pyyaml==6.0.3
check http_json 3.13 requests==2.34.2
check http_client 3.13 pyyaml==6.0.3
check mtconnect 3.13 requests==2.34.2 xmlschema==4.3.2
check dlt645 3.13 dlt645==3.2.0
check dlt645_client 3.13 dlt645==3.2.0 pyyaml==6.0.3
check dlt698 3.13 dlt698==1.1.0
check dlt698_client 3.13 dlt698==1.1.0 pyyaml==6.0.3
check focas 3.13
check custom 3.13
check custom_client 3.13 pyyaml==6.0.3

((${#failed[@]} == 0)) || { echo "failed: ${failed[*]}"; exit 1; }
