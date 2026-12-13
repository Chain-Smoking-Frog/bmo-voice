"""A call of another unit under the voice's own key, made once more with the unit's token where the key is refused."""

import os
import sys
import urllib.error
import urllib.request


def opened(address, token, data=None, headers=None, method=None):
    """The answer of the unit at `address`, asked under the key first where the data root holds one."""

    def ask(bearer):
        bearing = {**(headers or {}), "Authorization": "Bearer " + bearer}
        return urllib.request.urlopen(urllib.request.Request(address, data=data, headers=bearing, method=method))

    try:
        with open(os.path.join(os.environ["BMO_DATA_DIR"], "env", "identity", "voice.token")) as kept:
            key = kept.read().strip()
    except FileNotFoundError:
        key = ""

    if key:
        try:
            return ask(key)
        except urllib.error.HTTPError as refused:
            if refused.code not in (401, 403):
                raise
            print("the unit refused the voice's key; asked with its token", file=sys.stderr)

    return ask(token)
