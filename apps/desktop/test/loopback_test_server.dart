import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';

Uint8List testHeader(int length) =>
    (ByteData(4)..setUint32(0, length, Endian.big)).buffer.asUint8List();

List<int> testFrame(Object reply, {int status = 0}) {
  final body = utf8.encode(jsonEncode(reply));
  return [...testHeader(body.length + 1), status, ...body];
}

// Decode requests independently of the client, including multiple requests
// arriving in a single read. Requests carry no response status byte.
class LoopbackTestServer {
  LoopbackTestServer(this.listener, this.respond) {
    listener.listen((peer) {
      connections++;
      peers.add(peer);
      final buffer = <int>[];
      peer.listen(
        (chunk) {
          buffer.addAll(chunk);
          while (buffer.length >= 4) {
            final length = ByteData.sublistView(
              Uint8List.fromList(buffer.sublist(0, 4)),
            ).getUint32(0, Endian.big);
            expect(length, inInclusiveRange(1, 400 * 1024));
            if (buffer.length < length + 4) return;
            final request = jsonDecode(
              utf8.decode(buffer.sublist(4, length + 4)),
            ) as Map<String, dynamic>;
            buffer.removeRange(0, length + 4);
            requests.add(request);
            respond(peer, request);
          }
        },
        onDone: () {
          peers.remove(peer);
          peer.destroy();
        },
      );
    });
  }

  final ServerSocket listener;
  final void Function(Socket, Map<String, dynamic>) respond;
  final requests = <Map<String, dynamic>>[];
  final peers = <Socket>{};
  int connections = 0;
  int get port => listener.port;

  static Future<LoopbackTestServer> bind(
    void Function(Socket, Map<String, dynamic>) respond,
  ) async => LoopbackTestServer(
    await ServerSocket.bind(InternetAddress.loopbackIPv4, 0),
    respond,
  );

  Future<void> close() async {
    await listener.close();
    for (final peer in peers.toList()) {
      peer.destroy();
    }
  }
}
