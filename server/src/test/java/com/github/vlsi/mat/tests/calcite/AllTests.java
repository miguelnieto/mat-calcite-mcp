package com.github.vlsi.mat.tests.calcite;

import org.junit.runner.RunWith;
import org.junit.runners.Suite;

@RunWith(Suite.class)
@Suite.SuiteClasses({
    BasicQueriesTests.class,
    GetByKeyTests.class,
    TableFunctionsTests.class,
    CollectionsFunctionsTests.class,
    RowSetTableTests.class,
    SqlForObjectsTests.class,
    McpServerTests.class,
    QueryCommandTests.class,
    HeapInspectionsTests.class,
    DateFunctionsTests.class,
    QueryCancellationTests.class,
    ParseCommandTests.class,
    SkillCommandTests.class
})
public class AllTests {
}
