import 'dart:convert';

import 'package:flutter/widgets.dart';

/// Demo-only translations. Installed beside the regtest worker; excluded from
/// release wallet assets and shipping ARB files.
enum DemoLabel {
  alice,
  bob,
  carol,
  morgan,
  sam,
  newWallet,
  direct,
  restore,
  refused,
  mixed,
  syncCompare,
  testNetwork,
  step,
  next,
  switchTo,
  delete,
  deleteEvent,
  arrival,
  moreArrivals,
  offlineEvent,
  arrivalEvent,
  burstEvent,
  compareSync,
  stopped,
  receive,
  longNote,
  animated,
  share,
  shareReady,
  shareFailed,
  copyFailed,
  directFound,
  verified,
  balance,
  backupSaved,
  backupNote,
  welcome,
  importHint,
  restoreAction,
  restoring,
  checking,
  found,
  home,
  back,
  noPayments,
  refusedTitle,
  refusedBody,
  moveToProtected,
  reviewProtection,
  sweeping,
  sweptTitle,
  sweptHint,
  protectedLabel,
  recipient,
  directWallet,
  privateLookupWallet,
  feeHint,
  breakdown,
  shieldedChange,
  fundingInput,
  directReceivedHint,
  pirReceivedHint,
  syncIdleTitle,
  syncingDirect,
  syncingPir,
  bothFoundEvent,
  details,
  tx,
  block,
  fingerprint,
  addressChecks,
  paymentChecks,
  coinbaseCheck,
  allowed,
  directDownloadBytes,
  compactDownloadBytes,
  lookupDownloadBytes,
  blockDownloadBytes,
  paymentsRecovered,
  sentRecovered,
  sentFeeBreakdown,
  directTime,
  lookupTime,
}

typedef DemoCatalog = Map<DemoLabel, Map<String, String>>;

class DemoCopy extends InheritedWidget {
  const DemoCopy({required this.catalog, required super.child, super.key});

  static DemoCatalog parse(String json) {
    final values = jsonDecode(json) as Map<String, dynamic>;
    return {
      for (final entry in values.entries)
        DemoLabel.values.byName(entry.key): Map<String, String>.from(
          entry.value as Map,
        ),
    };
  }

  final DemoCatalog catalog;

  @override
  bool updateShouldNotify(DemoCopy oldWidget) => oldWidget.catalog != catalog;
}

extension DemoText on BuildContext {
  String demo(DemoLabel label, [Object? first, Object? second]) {
    final catalog = dependOnInheritedWidgetOfExactType<DemoCopy>()!.catalog;
    final language = Localizations.localeOf(this).languageCode;
    final text = catalog[label]![language]!;
    return text
        .replaceAll('{0}', first?.toString() ?? '')
        .replaceAll('{1}', second?.toString() ?? '');
  }
}
