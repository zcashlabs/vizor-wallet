import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../../core/config/network_config.dart';
import '../../rust/api/wallet.dart' as wallet;
import '../keystone/services/keystone_qr_config.dart';
import '../payment_links/models/vizor_payment_link.dart';
import 'flow.dart';

const _network = 'regtest';
const _directAmount = 1000000; // 0.01 TAZ
const _offlineAmount1 = 180000; // 0.0018 TAZ
const _offlineAmount2 = 90000; // 0.0009 TAZ
const _refusedAmount = 300000; // 0.003 TAZ
const _mixedBobAmount = 100000; // 0.001 TAZ (Carol gets 50,000 zat = 0.0005 TAZ)

void checkRegtest() {
  // Compile the recording ahead of time. JIT compilation of the first
  // desktop click can block the QR playback clock for several frames.
  const recording = kProfileMode && bool.fromEnvironment('VIZOR_NU9_RECORDING');
  if ((!kDebugMode && !recording) ||
      !Platform.isLinux ||
      kZcashDefaultNetworkName != _network ||
      !kPaymentLinkRegtestEnabled ||
      !Platform.environment.containsKey('VIZOR_NU9_SOCKET')) {
    throw StateError('Requires an isolated NU9 Linux regtest session.');
  }
}

/// Manages disposable Vizor FRB SQLite accounts for the 5-case live `zakurad`
/// PR #3029 regtest session. Seeds pass only over private pipes to `vizor-nu9`.
class Nu9Wallet {
  Nu9Wallet._(this._root, this._worker)
    : _lines = StreamIterator(
        _worker.stdout.transform(utf8.decoder).transform(const LineSplitter()),
      );

  final Directory _root;
  final Process _worker;
  final StreamIterator<String> _lines;
  int _tip = 0;
  int _sequence = 0;
  late Evidence _last;
  late String _bobUri;
  String? _morganBackup;
  String? _morganUri;
  Directory? _morganDb;
  bool _closed = false;

  static Future<Nu9Wallet> open() async {
    checkRegtest();
    final root = await Directory.systemTemp.createTemp('vizor-nu9-accounts-');
    final binary = File(
      Platform.resolvedExecutable,
    ).parent.uri.resolve('libexec/vizor-nu9');
    final process = await Process.start(binary.toFilePath(), ['wallet']);
    process.stderr.transform(utf8.decoder).listen(stderr.write);
    final client = Nu9Wallet._(root, process);
    try {
      await client._bootstrap();
      return client;
    } catch (_) {
      await client.close();
      rethrow;
    }
  }

  Future<Evidence> _invoke(
    String op, {
    String? phrase,
    String? input,
    int? amount,
    int? fragmentLength,
  }) async {
    _worker.stdin.writeln(
      jsonEncode({
        'op': op,
        'phrase': ?phrase,
        'input': ?input,
        'amount': ?amount,
        'fragmentLength': ?fragmentLength,
      }),
    );
    await _worker.stdin.flush();
    if (!await _lines.moveNext().timeout(const Duration(minutes: 4))) {
      throw StateError('Regtest worker stopped in $op.');
    }
    final result = jsonDecode(_lines.current) as Evidence;
    _tip = result['tip'] as int;
    return result;
  }

  Future<Directory> _folder() =>
      Directory('${_root.path}/${_sequence++}').create();
  String _db(Directory folder) => '${folder.path}/zcash_wallet_regtest.db';

  Future<void> _bootstrap() async {
    final folder = await _folder();
    final alice = await wallet.createWallet(
      network: _network,
      dbPath: _db(folder),
      birthdayHeight: BigInt.from(1),
    );
    await _invoke('fund', phrase: alice.mnemonic);
  }

  Future<Evidence> _createBob() async {
    final folder = await _folder();
    final bob = await wallet.createWallet(
      network: _network,
      dbPath: _db(folder),
      birthdayHeight: BigInt.from(_tip),
    );
    final data = await _invoke(
      'createBob',
      phrase: bob.mnemonic,
      fragmentLength: keystoneQrFragmentLength,
    );
    _bobUri = data['uri'] as String;
    return data;
  }

  Future<Evidence> _prepareBackup() async {
    final folder = await _folder();
    final morgan = await wallet.createWallet(
      network: _network,
      dbPath: _db(folder),
      birthdayHeight: BigInt.from(_tip),
    );
    final data = await _invoke('prepareBackup', phrase: morgan.mnemonic);
    _morganBackup = morgan.mnemonic;
    _morganUri = data['uri'] as String;
    _morganDb = folder;
    return data;
  }

  Future<Evidence> _wipe() async {
    checkRegtest();
    final folder = _morganDb!;
    if (folder.parent.path != _root.path || !await File(_db(folder)).exists()) {
      throw StateError('Missing disposable Morgan database.');
    }
    await folder.delete(recursive: true);
    if (await folder.exists()) {
      throw StateError('Failed to delete disposable wallet.');
    }
    _morganDb = null;
    final res = await _invoke('wipe');
    if (res['erased'] != true) throw StateError('Worker did not clear backup.');
    return res;
  }

  Future<Evidence> _restoreDirect() async {
    final backup = _morganBackup!;
    await wallet.importWallet(
      mnemonic: backup,
      bip39Passphrase: '',
      network: _network,
      dbPath: _db(await _folder()),
      birthdayHeight: BigInt.from(1),
    );
    final res = await _invoke('restoreDirect', phrase: backup);
    _morganBackup = null;
    if (res['uri'] != _morganUri) {
      throw StateError('Restored hybrid request changed.');
    }
    return res;
  }

  Future<String> _pasted(String expected) async {
    final pasted = await Clipboard.getData(Clipboard.kTextPlain);
    if (pasted?.text != expected) {
      throw StateError('Incomplete clipboard transfer.');
    }
    return pasted!.text!;
  }

  Future<Evidence> perform(Scenario scenario, Stage stage) async {
    final current = switch (stage) {
      // Case 01
      Stage.request => await _createBob(),
      Stage.paste => {
        ...await _invoke('pasteDirect', input: await _pasted(_bobUri)),
        'pasted': _bobUri,
        'recipient': _bobUri.split('?').first.replaceFirst('zcash:', ''),
        'amount': _directAmount,
      },
      Stage.pay => {
        ...await _invoke('payDirect', amount: _directAmount),
        'recipient': _last['recipient'],
      },
      Stage.incoming => await _invoke('receiveDirect'),
      // Case 02
      Stage.backup => await _prepareBackup(),
      Stage.wipe => await _wipe(),
      Stage.offline => await _invoke(
        'offlineArrival',
        input: 'morgan-offline-1',
        amount: _offlineAmount1,
      ),
      Stage.burst => await _invoke(
        'offlineArrival',
        input: 'morgan-offline-2',
        amount: _offlineAmount2,
      ),
      Stage.restoring => {'tip': _tip},
      Stage.restore => await _restoreDirect(),
      Stage.history => {..._last},
      // Case 03
      Stage.refusedNotice => await _invoke(
        'detectRefused',
        phrase: (await wallet.createWallet(
          network: _network,
          dbPath: _db(await _folder()),
          birthdayHeight: BigInt.from(_tip),
        )).mnemonic,
        amount: _refusedAmount,
      ),
      Stage.sweepReview => await _invoke('quoteSweep'),
      Stage.sweeping => {'tip': _tip},
      Stage.swept => await _invoke('sweepRefused'),
      // Case 04
      Stage.quote => await _invoke(
        'quoteMixed',
        phrase: (await wallet.createWallet(
          network: _network,
          dbPath: _db(await _folder()),
          birthdayHeight: BigInt.from(_tip),
        )).mnemonic,
        amount: _mixedBobAmount,
      ),
      Stage.sendMixed => await _invoke('sendMixed', amount: _mixedBobAmount),
      Stage.receivedDirect => await _invoke('receiveMixedDirect'),
      Stage.receivedPir => await _invoke('receiveMixedPir'),
      // Case 05 (strict owner isolation: Bob direct, Carol lookup)
      Stage.burstMine => await _invoke('mineBurst'),
      Stage.syncDirect => await _invoke('runDirectSync'),
      Stage.directResult => {..._last},
      Stage.syncPir => await _invoke('runPirSync'),
      Stage.pirResult => {..._last},
    };
    if (stage == scenario.steps.last) {
      final agree = await _invoke('agree');
      if (agree['height'] != current['tip']) {
        throw StateError('Node height mismatch.');
      }
      current['tipHash'] = agree['hash'];
    }
    _last = current;
    return current;
  }

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    try {
      await _worker.stdin.close();
      await _lines.cancel();
      final status = await _worker.exitCode.timeout(
        const Duration(seconds: 5),
        onTimeout: () {
          _worker.kill(ProcessSignal.sigkill);
          return _worker.exitCode;
        },
      );
      if (status != 0) {
        throw StateError('NU9 wallet worker exited with $status.');
      }
    } finally {
      if (await _root.exists()) await _root.delete(recursive: true);
    }
  }
}
