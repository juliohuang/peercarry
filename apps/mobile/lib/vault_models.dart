import 'app_localizations.dart';

enum VaultCategory { system, database, redis, website }

String vaultCategoryLabel(VaultCategory value, AppLocalizations l10n) =>
    switch (value) {
      VaultCategory.system => l10n.text('systemCategory'),
      VaultCategory.database => l10n.text('databaseCategory'),
      VaultCategory.redis => 'Redis',
      VaultCategory.website => l10n.text('website'),
    };

class VaultEntry {
  const VaultEntry({
    required this.id,
    required this.name,
    required this.category,
    required this.environment,
    required this.address,
    this.port,
    required this.username,
    required this.password,
    required this.tls,
    required this.usage,
    required this.tags,
    required this.updatedAt,
    this.databaseName,
    this.expiresAt,
  });

  final String id;
  final String name;
  final VaultCategory category;
  final String environment;
  final String address;
  final int? port;
  final String username;
  final String password;
  final bool tls;
  final String usage;
  final List<String> tags;
  final String? databaseName;
  final DateTime? expiresAt;
  final DateTime updatedAt;
}

/// UI boundary for a separately implemented, authenticated encrypted vault.
/// This interface intentionally contains no HTTP or cryptographic behavior.
abstract interface class VaultController {
  bool get isAvailable;
  Future<void> unlock(String masterPassword);
  Future<void> lock();
  Future<List<VaultEntry>> list({String query = ''});
  Future<VaultEntry> create(VaultEntry entry);
  Future<VaultEntry> update(VaultEntry entry);
  Future<void> delete(String id);
}
