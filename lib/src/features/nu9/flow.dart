import 'dart:typed_data';
import 'dart:convert';

import '../../core/profile_pictures.dart' show kDefaultProfilePictureId;

/// Five live `zakurad` PR #3029 regtest scenarios comparing direct zero-PIR
/// hybrid delivery with opt-in Discovery PIR. Automatic progress belongs to
/// the wallet; actor switches and network events belong to the presenter.
enum Stage {
  // Case 01 — Full-key hybrid direct payment
  request,
  paste,
  pay,
  incoming,
  // Case 02 — Direct seed restore & ovk_hybrid sender recovery
  backup,
  wipe,
  offline,
  burst,
  restoring,
  restore,
  history,
  // Case 03 — Refused ECDH-only payment & sweep (+ coinbase exemption)
  refusedNotice,
  sweepReview,
  sweeping,
  swept,
  // Case 04 — Mixed 1,120 B transaction interop (direct + opt-in PIR)
  quote,
  sendMixed,
  receivedDirect,
  receivedPir,
  // Case 05 — High-volume sync comparison (strict owner isolation)
  burstMine,
  syncDirect,
  directResult,
  syncPir,
  pirResult;

  bool get isQr => this == request;
  bool get hasCopy => isQr;
  bool get automatic => switch (this) {
    restoring || sweeping || syncDirect || syncPir => true,
    _ => false,
  };

  bool get presenterAction => switch (this) {
    request || backup || wipe || offline || history || burstMine => true,
    _ => false,
  };

  bool get notice => this == refusedNotice;
}

enum Account {
  alice('pfp-03'),
  bob('pfp-02'),
  carol('pfp-07'),
  morgan('pfp-05'),
  sam('pfp-08'),
  empty(kDefaultProfilePictureId);

  const Account(this.avatar);
  final String avatar;

  // The wiped device displays Vizor's default avatar and "New wallet".
  String get labelKey => this == empty ? 'newWallet' : name;
}

enum Scenario {
  direct([Stage.request, Stage.paste, Stage.pay, Stage.incoming]),
  restore([
    Stage.backup,
    Stage.wipe,
    Stage.offline,
    Stage.burst,
    Stage.restoring,
    Stage.restore,
    Stage.history,
  ]),
  refused([
    Stage.refusedNotice,
    Stage.sweepReview,
    Stage.sweeping,
    Stage.swept,
  ]),
  mixed([
    Stage.quote,
    Stage.sendMixed,
    Stage.receivedDirect,
    Stage.receivedPir,
  ]),
  syncCompare([
    Stage.burstMine,
    Stage.syncDirect,
    Stage.directResult,
    Stage.syncPir,
    Stage.pirResult,
  ]);

  const Scenario(this.steps);
  final List<Stage> steps;
  int get id => index + 1;

  Account owner(Stage stage) => switch (this) {
    direct => switch (stage) {
      Stage.request || Stage.incoming => Account.bob,
      _ => Account.alice,
    },
    restore => switch (stage) {
      Stage.wipe ||
      Stage.offline ||
      Stage.burst ||
      Stage.restoring => Account.empty,
      _ => Account.morgan,
    },
    refused => Account.sam,
    mixed => switch (stage) {
      Stage.receivedDirect => Account.bob,
      Stage.receivedPir => Account.carol,
      _ => Account.alice,
    },
    syncCompare =>
      stage == Stage.syncPir || stage == Stage.pirResult
          ? Account.carol
          : Account.bob,
  };
}

typedef Evidence = Map<String, dynamic>;

/// PR #3029 ZIP 317 fee breakdown for the mixed 3-output `1,120 B` bundle:
/// 3 Ironwood outputs × (1 + ceil(1120/272) = 6) = 18 logical actions, plus
/// 1 funding input action = 19 logical actions × 5,000 zat = 95,000 zat.
int mixedFeePerOutput(Evidence quote) {
  final outputs = quote['outputs'] as int;
  final totalActions = quote['logical'] as int;
  final inputActions = (quote['inputLogical'] as int?) ?? 0;
  final ironwoodActions = totalActions - inputActions;
  final rate = quote['marginal'] as int;
  if (outputs != 3 ||
      ironwoodActions <= 0 ||
      inputActions < 0 ||
      rate <= 0 ||
      ironwoodActions % outputs != 0 ||
      quote['fee'] != totalActions * rate) {
    throw StateError('Inconsistent fee for the mixed payment.');
  }
  return ironwoodActions ~/ outputs * rate;
}

String receiveText(Stage stage, Evidence data) => data['uri'] as String;

Uint8List? paymentPayload(Stage stage, Evidence data) {
  if (stage.isQr) return utf8.encode(receiveText(stage, data));
  if (stage == Stage.paste) return utf8.encode(data['pasted'] as String);
  return null;
}
