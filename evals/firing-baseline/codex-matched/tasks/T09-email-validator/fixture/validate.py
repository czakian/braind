import re


def is_email(s):
    return re.match(r'^.+@.+\..+$', s) is not None
