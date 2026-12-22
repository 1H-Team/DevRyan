// The user part of a web address (`https://<user>:<password>@host`). It ends at
// the last `@` before the path. `git@host:` and `ssh://git@host/` name an
// account and stay as they are.
const ADDRESS_USER = /^(\s*(?:https?|ftps?):\/\/)[^/?#]*@/i;
const ADDRESS_USERS_IN_TEXT = /\b((?:https?|ftps?):\/\/)[^\s/?#]*@/gi;

/** One remote address without its user part. */
export const withoutAddressUser = (address) => String(address ?? '').replace(ADDRESS_USER, '$1');

/**
 * A copy of a response or an operation record in which no text holds an address
 * with a user part. Not for file contents: these have to stay as they are.
 */
export function withoutAddressUsers(value) {
  if (typeof value === 'string') return value.replace(ADDRESS_USERS_IN_TEXT, '$1');
  if (Array.isArray(value)) return value.map(withoutAddressUsers);
  if (value && typeof value === 'object' && typeof value.toJSON !== 'function') {
    return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, withoutAddressUsers(entry)]));
  }
  return value;
}
