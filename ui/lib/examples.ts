import { countOf, orderOf } from './connect';
import type { Area, BaseMap, Point } from './types';

export interface Target {
  host: string;
  port: number;
  unit: number;
}

interface Example {
  id: string;
  name: string;
  /** 코드를 저장할 파일 이름 */
  file: string;
  install: string;
  code: (point: Point, map: BaseMap, target: Target) => string;
}

const pick = <T>(area: Area, holding: T, input: T, coil: T, discrete: T): T => ({ holding, input, coil, discrete })[area];
const isBit = (area: Area) => area === 'coil' || area === 'discrete';

/** 받은 레지스터를 값으로 바꾸는 데 필요한 것. 주석 한 줄이라 줄바꿈을 없앤다 */
function note(point: Point, map: BaseMap): string {
  const order = orderOf(point, map);
  const scale = point.type === 'bool' || point.type === 'string' ? '' : `x${point.scale ?? 1}${point.offset ? ` + ${point.offset}` : ''} ${point.unit ?? ''}`;
  return `${point.name}: ${[point.type, order, scale].filter(Boolean).join(' ')}`.replace(/\s+/g, ' ').trim();
}

/** 서로 다른 라이브러리로 항목 하나를 읽는 완성된 프로그램. 바꾸면 네 영역 모두 실행 중인 기기로 확인한다. */
export const EXAMPLES: Example[] = [
  {
    id: 'python',
    name: 'Python',
    file: 'read.py',
    install: 'pip install pymodbus',
    code: (point, map, { host, port, unit }) => `from pymodbus.client import ModbusTcpClient

client = ModbusTcpClient("${host}", port=${port})
client.connect()
reply = client.${pick(point.area, 'read_holding_registers', 'read_input_registers', 'read_coils', 'read_discrete_inputs')}(${point.address}, count=${countOf(point)}, device_id=${unit})
if reply.isError():
    print(reply)
else:
    print(reply.${isBit(point.area) ? 'bits[0]' : 'registers'})  # ${note(point, map)}
client.close()`,
  },
  {
    id: 'javascript',
    name: 'JavaScript (Node.js)',
    file: 'read.mjs',
    install: 'npm install modbus-serial',
    code: (point, map, { host, port, unit }) => `import ModbusRTU from "modbus-serial";

const client = new ModbusRTU();
await client.connectTCP("${host}", { port: ${port} });
client.setID(${unit});
client.setTimeout(2000);
const { data } = await client.${pick(point.area, 'readHoldingRegisters', 'readInputRegisters', 'readCoils', 'readDiscreteInputs')}(${point.address}, ${countOf(point)});
console.log(data${isBit(point.area) ? '[0]' : ''}); // ${note(point, map)}
client.close(() => {});`,
  },
  {
    id: 'java',
    name: 'Java',
    file: 'Read.java',
    install: `<dependency>
  <groupId>com.ghgande</groupId>
  <artifactId>j2mod</artifactId>
  <version>3.4.0</version>
</dependency>`,
    code: (point, map, { host, port, unit }) => `import com.ghgande.j2mod.modbus.facade.ModbusTCPMaster;

public class Read {
    public static void main(String[] args) throws Exception {
        ModbusTCPMaster client = new ModbusTCPMaster("${host}", ${port});
        client.connect();
        try {
            // ${note(point, map)}
${
  isBit(point.area)
    ? `            System.out.println(client.${pick(point.area, '', '', 'readCoils', 'readInputDiscretes')}(${unit}, ${point.address}, ${countOf(point)}).getBit(0));`
    : `            for (var register : client.${pick(point.area, 'readMultipleRegisters', 'readInputRegisters', '', '')}(${unit}, ${point.address}, ${countOf(point)})) {
                System.out.println(register.toUnsignedShort());
            }`
}
        } finally {
            client.disconnect();
        }
    }
}`,
  },
  {
    id: 'csharp',
    name: 'C#',
    file: 'Program.cs',
    install: 'dotnet add package NModbus',
    code: (point, map, { host, port, unit }) => `using System.Net.Sockets;
using NModbus;

using var tcp = new TcpClient("${host}", ${port});
using var client = new ModbusFactory().CreateMaster(tcp);
client.Transport.ReadTimeout = 2000;
var data = await client.${pick(point.area, 'ReadHoldingRegistersAsync', 'ReadInputRegistersAsync', 'ReadCoilsAsync', 'ReadInputsAsync')}(${unit}, ${point.address}, ${countOf(point)});
Console.WriteLine(string.Join(" ", data)); // ${note(point, map)}`,
  },
  {
    id: 'go',
    name: 'Go',
    file: 'main.go',
    install: 'go get github.com/goburrow/modbus',
    code: (point, map, { host, port, unit }) => `package main

import (
	"fmt"
	"log"

	"github.com/goburrow/modbus"
)

func main() {
	handler := modbus.NewTCPClientHandler("${host}:${port}")
	handler.SlaveId = ${unit}
	if err := handler.Connect(); err != nil {
		log.Fatal(err)
	}
	defer handler.Close()

	data, err := modbus.NewClient(handler).${pick(point.area, 'ReadHoldingRegisters', 'ReadInputRegisters', 'ReadCoils', 'ReadDiscreteInputs')}(${point.address}, ${countOf(point)})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Printf("% X\\n", data) // ${note(point, map)}
}`,
  },
  {
    id: 'rust',
    name: 'Rust',
    file: 'src/main.rs',
    install: `cargo add tokio --features macros,rt-multi-thread
cargo add tokio-modbus`,
    code: (point, map, { host, port, unit }) => `use tokio_modbus::prelude::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = "${host}:${port}".parse()?;
    let mut client = tcp::connect_slave(address, Slave(${unit})).await?;
    let data = client.${pick(point.area, 'read_holding_registers', 'read_input_registers', 'read_coils', 'read_discrete_inputs')}(${point.address}, ${countOf(point)}).await??;
    println!("{data:?}"); // ${note(point, map)}
    client.disconnect().await?;
    Ok(())
}`,
  },
  {
    id: 'c',
    name: 'C / C++',
    file: 'read.c',
    install: `# macOS: brew install libmodbus
# Debian, Ubuntu: apt install libmodbus-dev
cc read.c $(pkg-config --cflags --libs libmodbus) -o read`,
    code: (point, map, { host, port, unit }) => `#include <errno.h>
#include <modbus.h>
#include <stdio.h>

int main(void) {
    modbus_t *client = modbus_new_tcp("${host}", ${port});
    ${isBit(point.area) ? 'uint8_t' : 'uint16_t'} data[${countOf(point)}];
    modbus_set_slave(client, ${unit});
    if (modbus_connect(client) == -1 ||
        ${pick(point.area, 'modbus_read_registers', 'modbus_read_input_registers', 'modbus_read_bits', 'modbus_read_input_bits')}(client, ${point.address}, ${countOf(point)}, data) == -1) {
        fprintf(stderr, "%s\\n", modbus_strerror(errno));
        modbus_free(client);
        return 1;
    }
    /* ${note(point, map).replaceAll('*/', '')} */
    for (int i = 0; i < ${countOf(point)}; i++) printf("%d\\n", data[i]);
    modbus_close(client);
    modbus_free(client);
    return 0;
}`,
  },
  {
    id: 'php',
    name: 'PHP',
    file: 'read.php',
    install: 'composer require aldas/modbus-tcp-client',
    code: (point, map, { host, port, unit }) => {
      const kind = pick(point.area, 'ReadHoldingRegisters', 'ReadInputRegisters', 'ReadCoils', 'ReadInputDiscretes');
      return `<?php
require 'vendor/autoload.php';

use ModbusTcpClient\\Network\\BinaryStreamConnection;
use ModbusTcpClient\\Packet\\ModbusFunction\\${kind}Request;
use ModbusTcpClient\\Packet\\ResponseFactory;

$client = BinaryStreamConnection::getBuilder()->setHost('${host}')->setPort(${port})->build();
try {
    $reply = $client->connect()->sendAndReceive(new ${kind}Request(${point.address}, ${countOf(point)}, ${unit}));
    // ${note(point, map).replaceAll('?>', '')}
${
  isBit(point.area)
    ? '    var_dump(ResponseFactory::parseResponseOrThrow($reply)[0]);'
    : `    foreach (ResponseFactory::parseResponseOrThrow($reply)->getWords() as $word) {
        echo $word->getUInt16(), PHP_EOL;
    }`
}
} finally {
    $client->close();
}`;
    },
  },
  {
    id: 'ruby',
    name: 'Ruby',
    file: 'read.rb',
    install: 'gem install rmodbus',
    code: (point, map, { host, port, unit }) => `require "rmodbus"

ModBus::TCPClient.new("${host}", ${port}) do |client|
  client.with_slave(${unit}) do |device|
    p device.${pick(point.area, 'read_holding_registers', 'read_input_registers', 'read_coils', 'read_discrete_inputs')}(${point.address}, ${countOf(point)}) # ${note(point, map)}
  end
end`,
  },
];
