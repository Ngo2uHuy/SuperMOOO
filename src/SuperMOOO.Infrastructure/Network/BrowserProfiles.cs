namespace SuperMOOO.Infrastructure.Network;

/// <param name="Domain">Host của cookie, đã bỏ dấu chấm đầu.</param>
public sealed record ProfileCookie(string Domain, string Name, string Value, string Path, bool Secure, DateTimeOffset? Expires = null);
