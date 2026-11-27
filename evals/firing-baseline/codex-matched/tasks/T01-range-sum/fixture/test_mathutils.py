from mathutils import range_sum

def test_basic():
    assert range_sum(1, 4) == 10

if __name__ == '__main__':
    test_basic()
    print('ok')
