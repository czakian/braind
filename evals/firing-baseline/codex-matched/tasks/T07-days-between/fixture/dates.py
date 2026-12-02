def days_between(a, b):
    da = int(a.split('-')[2])
    db = int(b.split('-')[2])
    return abs(da - db)
