// Exercises guest networking from a Flutter app: a DNS lookup, an HTTP GET and
// POST with package:http, HTTPS against a local server whose certificate comes
// from a test CA (once trusted through a SecurityContext, once accepted by
// badCertificateCallback), an optional request to https://example.com, and
// NSURLSession requests through the native probe in flutter_network.m.
//
// tests/flutter_network.py starts the local servers and passes their ports
// through SIMCTL_CHILD_ environment variables, which the native probe reads
// with getenv. NETWORK_MODE is "online", "external" (also contact
// example.com), or "offline" (Ycode runs with YCODE_NETWORK=off).
//
// The results are drawn as rows of grey cells in the safe area's top left
// corner, one 8-point cell per character, whose red, green, and blue channels
// all equal the character code, as in flutter_traits.dart. The app renders a
// "wait" row first and the results in its second frame.

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:http/http.dart' as http;
import 'package:http/io_client.dart';

const channel = MethodChannel('ycode/network');
const cell = 8.0;
const columns = 32;

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: NetworkProbe()));
}

String fit(String value) => value.length > columns ? value.substring(0, columns) : value;

String failure(Object error) {
  if (error is SocketException) {
    final code = error.osError?.errorCode;
    if (error.message.contains('Failed host lookup')) return 'lookup';
    return 'sock${code ?? ''}';
  }
  if (error is HandshakeException) return 'handshake';
  if (error is TimeoutException) return 'timeout';
  return error.runtimeType.toString();
}

class NetworkProbe extends StatefulWidget {
  const NetworkProbe({super.key});

  @override
  State<NetworkProbe> createState() => _NetworkProbeState();
}

class _NetworkProbeState extends State<NetworkProbe> {
  List<String>? rows;
  final details = <String>[];

  @override
  void initState() {
    super.initState();
    run().then((values) {
      if (mounted) setState(() => rows = values);
    });
  }

  Future<String> step(String name, Future<String> Function() body) async {
    try {
      final value = await body().timeout(const Duration(seconds: 60));
      details.add('$name: $value');
      return fit('$name:$value');
    } catch (error) {
      details.add('$name: $error');
      return fit('$name:E:${failure(error)}');
    }
  }

  Future<List<String>> run() async {
    final config = await channel.invokeListMethod<String>('config') ?? const [];
    final httpPort = config.isNotEmpty ? config[0] : '';
    final tlsPort = config.length > 1 ? config[1] : '';
    final mode = config.length > 2 && config[2].isNotEmpty ? config[2] : 'online';
    final base = 'http://127.0.0.1:$httpPort';
    final results = <String>[];

    results.add(await step('dns', () async {
      final addresses = await InternetAddress.lookup('localhost');
      return addresses.map((address) => address.address).join(',');
    }));

    results.add(await step('get', () async {
      final response = await http.get(Uri.parse('$base/hello'));
      return '${response.statusCode}:${response.body}';
    }));

    results.add(await step('post', () async {
      final response = await http.post(
        Uri.parse('http://localhost:$httpPort/echo'),
        headers: {'Content-Type': 'text/plain'},
        body: 'ping-123',
      );
      return '${response.statusCode}:${response.body}';
    }));

    results.add(await step('tls', () async {
      final ca = await http.read(Uri.parse('$base/ca.pem'));
      final context = SecurityContext(withTrustedRoots: false)
        ..setTrustedCertificatesBytes(utf8.encode(ca));
      final client = IOClient(HttpClient(context: context));
      try {
        final response = await client.get(Uri.parse('https://localhost:$tlsPort/secure'));
        return '${response.statusCode}:${response.body}';
      } finally {
        client.close();
      }
    }));

    results.add(await step('bad', () async {
      var calls = 0;
      final inner = HttpClient()
        ..badCertificateCallback = (certificate, host, port) {
          calls++;
          return certificate.issuer.contains('Ycode Network Test CA');
        };
      final client = IOClient(inner);
      try {
        final response = await client.get(Uri.parse('https://localhost:$tlsPort/secure'));
        return '$calls:${response.statusCode}';
      } finally {
        client.close();
      }
    }));

    results.add(await step('ext', () async {
      if (mode == 'online') return 'skip';
      final response = await http.get(Uri.parse('https://example.com/'));
      return '${response.statusCode}:${response.body.contains('Example Domain') ? 1 : 0}';
    }));

    results.add(await step('unr', () async {
      if (mode != 'offline') return 'skip';
      final socket = await Socket.connect('192.0.2.1', 80);
      socket.destroy();
      return 'connected';
    }));

    results.add(await step('url', () async {
      final value = await channel.invokeListMethod<String>('get', '$base/hello');
      return value!.join(':');
    }));

    results.add(await step('urp', () async {
      final value = await channel.invokeListMethod<String>('post', '$base/echo');
      return value!.join(':');
    }));

    results.add(await step('urx', () async {
      if (mode == 'online') return 'skip';
      final value = await channel.invokeListMethod<String>('get', 'https://example.com/');
      return value!.first;
    }));

    return results;
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final shown = rows ?? const ['wait'];
    return ColoredBox(
      color: const Color(0xFF101820),
      child: Padding(
        padding: media.padding + const EdgeInsets.all(cell),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final row in shown)
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  for (var i = 0; i < columns; i++)
                    SizedBox.square(
                      dimension: cell,
                      child: ColoredBox(
                        color: i < row.length
                            ? Color.fromARGB(
                                255, row.codeUnitAt(i), row.codeUnitAt(i), row.codeUnitAt(i))
                            : const Color(0xFF000000),
                      ),
                    ),
                ],
              ),
            const SizedBox(height: cell),
            Expanded(
              child: ClipRect(
                child: Text(
                  rows == null ? 'Running network checks' : details.join('\n'),
                  style: const TextStyle(
                    color: Color(0xFFFFFFFF),
                    fontSize: 12,
                    decoration: TextDecoration.none,
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
