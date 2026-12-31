package storage

import (
	"fmt"
	"os"
	"slices"
	"testing"
)

// TestTenantLegacy writes a storage with legacy indexes of two tenants and checks it after changes by the port, see run.sh.
// crates/esm-storage-cluster/examples/legacy.rs is the other side.
func TestTenantLegacy(t *testing.T) {
	const day = 1749513600000 // 2025-06-10
	tr := TimeRange{MinTimestamp: day, MaxTimestamp: day + msecPerDay - 1}
	path := os.Getenv("TENANT_LEGACY_DIR")
	rows := func(accountID, projectID uint32, n int) []MetricRow {
		var mrs []MetricRow
		for i := range n {
			mn := MetricName{AccountID: accountID, ProjectID: projectID, MetricGroup: fmt.Appendf(nil, "m_%d", i)}
			mrs = append(mrs, MetricRow{MetricNameRaw: mn.marshalRaw(nil), Timestamp: day + int64(i), Value: float64(i)})
		}
		return mrs
	}
	check := func(s *Storage, accountID, projectID uint32, want ...string) {
		t.Helper()
		got, err := s.SearchLabelValues(noDeadlineContext, nil, accountID, projectID, "__name__", nil, tr, 1000, 1000)
		if err != nil {
			t.Fatal(err)
		}
		slices.Sort(got)
		if !slices.Equal(got, want) {
			t.Fatalf("unexpected series of %d:%d; got %q; want %q", accountID, projectID, got, want)
		}
	}

	if os.Getenv("TENANT_LEGACY_STEP") == "write" {
		s := MustOpenStorage(path, OpenOptions{})
		for _, tenant := range [][2]uint32{{0, 0}, {3, 4}} {
			s.AddRows(rows(tenant[0], tenant[1], 3+int(tenant[0])), defaultPrecisionBits)
			s.DebugFlush()
			s = mustConvertToLegacy(s, tenant[0], tenant[1])
		}
		s.MustClose()
		return
	}
	s := MustOpenStorage(path, OpenOptions{})
	defer s.MustClose()
	// The port has deleted m_1 of the second tenant and added new to the first one.
	check(s, 0, 0, "m_0", "m_1", "m_2", "new")
	check(s, 3, 4, "m_0", "m_2", "m_3", "m_4", "m_5")
	tfs := NewTagFilters(0, 0)
	if err := tfs.Add(nil, []byte("m_2"), false, false); err != nil {
		t.Fatal(err)
	}
	if n, err := s.DeleteSeries(noDeadlineContext, nil, []*TagFilters{tfs}, 1000); err != nil || n != 1 {
		t.Fatalf("cannot delete the series: n=%d, err=%v", n, err)
	}
	check(s, 0, 0, "m_0", "m_1", "new")
	check(s, 3, 4, "m_0", "m_2", "m_3", "m_4", "m_5")
}
