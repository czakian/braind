import json

DEFAULTS = {
    'host': 'localhost',
    'port': 8000,
    'tls': {'enabled': False, 'verify': True},
}


def load_config(path):
    with open(path) as f:
        user = json.load(f)
    return {**user, **DEFAULTS}
